//! 每个房间独立管理邀请和会话。界面只拿本次递增的操作编号与临时核对码，不暴露账号、地址或公钥。
use super::*;
use iroh::RelayUrl;
use std::time::Instant;

pub(super) const ACCEPTED: u8 = 1;
pub(super) const PENDING: u8 = 2;
pub(super) const REVIEW: Duration = Duration::from_secs(90);
pub(crate) const MAX_INVITES: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ticket {
    Shared,
    Personal,
    Once,
}

pub(crate) struct Invitation {
    pub id: u64,
    pub kind: Ticket,
    pub code: Option<String>,
}

pub(crate) struct Visitor {
    pub id: u64,
    pub label: String,
    pub invite: u64,
    pub route: Option<Route>,
    pub remaining: Option<u64>,
}

pub(crate) struct Guests {
    pub approval: bool,
    pub invites: Vec<Invitation>,
    pub peers: Vec<Visitor>,
    pub shared: Option<usize>,
}

pub(crate) enum Command {
    Issue(Ticket),
    Revoke(u64),
    Approval(bool),
    Decide(u64, bool),
    Disconnect(u64),
    Share(Option<Arc<Manifest>>),
}

/// 邀请秘密只留在管理循环。控制命令和界面快照都不持有可打印的原始密钥。
struct Pass {
    id: u64,
    kind: Ticket,
    secret: [u8; 16],
    key: hmac::Key,
}

impl Pass {
    fn new(id: u64, kind: Ticket) -> Self {
        let secret = rand::random();
        Self {
            id,
            kind,
            secret,
            key: invite::key(&secret),
        }
    }
}

/// 审批只绑定本次 QUIC 连接。短码用于双方口头核对，不能凭短码加入或跨会话恢复身份。
pub(super) fn label(public: &[u8]) -> String {
    hex::encode_upper(&public[..5])
}

pub(super) struct Attempt {
    conn: Connection,
    proof: Vec<u8>,
    answer: oneshot::Sender<Verdict>,
}

enum Verdict {
    Accept,
    Pending(oneshot::Receiver<bool>),
    Reject,
}

struct Review {
    expires: Instant,
    answer: oneshot::Sender<bool>,
}

struct Member {
    id: u64,
    invite: u64,
    conn: Connection,
    review: Option<Review>,
}

pub(super) struct Gate {
    serial: u64,
    passes: Vec<Pass>,
    members: Vec<Member>,
    approval: bool,
    environment: watch::Sender<Option<Arc<Vec<u8>>>>,
    count: Option<usize>,
}

impl Gate {
    pub(super) fn new() -> Self {
        // 公共邀请码保持原来的即用行为。开启审批只影响后续请求，不倒签已经建立的连接。
        Self {
            serial: 1,
            passes: vec![Pass::new(1, Ticket::Shared)],
            members: Vec::new(),
            approval: false,
            environment: watch::channel(None).0,
            count: None,
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<Option<Arc<Vec<u8>>>> {
        self.environment.subscribe()
    }

    pub(super) fn snapshot(&self, endpoint: &Endpoint, relay: Option<&RelayUrl>) -> Guests {
        let now = Instant::now();
        let invites = self
            .passes
            .iter()
            .map(|pass| Invitation {
                id: pass.id,
                kind: pass.kind,
                code: relay.map(|url| invite::encode(endpoint.id(), &pass.secret, url)),
            })
            .collect();
        let peers = self
            .members
            .iter()
            .map(|member| Visitor {
                id: member.id,
                label: label(member.conn.remote_id().as_bytes()),
                invite: member.invite,
                route: route(&member.conn),
                remaining: member
                    .review
                    .as_ref()
                    .map(|review| review.expires.saturating_duration_since(now).as_secs()),
            })
            .collect();
        Guests {
            approval: self.approval,
            invites,
            peers,
            shared: self.count,
        }
    }

    /// 永不重用行号。过期、断线、拒绝与撤销都先释放待审批的发送端，让等待线程及时退出。
    pub(super) fn expire(&mut self) {
        let now = Instant::now();
        self.members.retain(|member| {
            member.conn.close_reason().is_none()
                && member
                    .review
                    .as_ref()
                    .is_none_or(|pending| now < pending.expires && !pending.answer.is_closed())
        });
    }

    fn issue(&mut self, kind: Ticket) {
        if self.passes.len() < MAX_INVITES {
            self.serial += 1;
            self.passes.push(Pass::new(self.serial, kind));
        }
    }

    fn revoke(&mut self, id: u64) {
        let Some(index) = self.passes.iter().position(|pass| pass.id == id) else {
            return;
        };
        let old = self.passes.remove(index);
        // 撤销只禁止继续使用凭证，已进入的访客可单独断开。作废公共码后立即换发新码。
        self.members
            .retain(|member| member.invite != id || member.review.is_none());
        if old.kind == Ticket::Shared {
            self.issue(Ticket::Shared);
        }
    }

    fn consumed(&mut self, id: u64) {
        if self
            .passes
            .iter()
            .any(|pass| pass.id == id && pass.kind == Ticket::Once)
        {
            self.revoke(id);
        }
    }

    pub(super) fn apply(&mut self, command: Command) {
        self.expire();
        match command {
            Command::Issue(kind) if kind != Ticket::Shared => self.issue(kind),
            Command::Issue(_) => (),
            Command::Revoke(id) => self.revoke(id),
            Command::Approval(enabled) => self.approval = enabled,
            Command::Disconnect(id) => {
                if let Some(index) = self
                    .members
                    .iter()
                    .position(|row| row.id == id && row.review.is_none())
                {
                    let member = self.members.remove(index);
                    member.conn.close(0u32.into(), b"removed");
                }
            }
            Command::Decide(id, allow) => {
                let Some(index) = self.members.iter().position(|row| row.id == id) else {
                    return;
                };
                let Some(review) = self.members[index].review.take() else {
                    return;
                };
                let invite = self.members[index].invite;
                // 失效请求不消耗名额；成功放行后同步撤销同码的其它待审请求，下一条命令才能运行。
                if review.answer.send(allow).is_ok() && allow {
                    self.consumed(invite);
                } else {
                    self.members.remove(index);
                }
            }
            Command::Share(manifest) => {
                // 编码前再次受协议上限约束；不发送未经审核的本地记录、路径或下载地址。
                let bytes = manifest
                    .as_ref()
                    .and_then(|value| value.encode().ok())
                    .map(Arc::new);
                self.count = bytes
                    .as_ref()
                    .and_then(|_| manifest.as_ref().map(|value| value.mods.len()));
                self.environment.send_replace(bytes);
            }
        }
    }

    fn match_pass(&self, public: &[u8], proof: &[u8]) -> Option<u64> {
        self.passes
            .iter()
            .find(|pass| hmac::verify(&pass.key, public, proof).is_ok())
            .map(|pass| pass.id)
    }

    pub(super) fn request(&mut self, attempt: Attempt) {
        self.expire();
        let Attempt {
            conn,
            proof,
            answer,
        } = attempt;
        // 在唯一持有实时凭证表的线程验证。即使握手在撤销前开始，也不能用过时的密钥副本通过。
        let Some(invite) = self.match_pass(conn.remote_id().as_bytes(), &proof) else {
            let _ = answer.send(Verdict::Reject);
            return;
        };
        if self.members.len() >= MAX_PEERS || conn.close_reason().is_some() {
            let _ = answer.send(Verdict::Reject);
            return;
        }
        let review = if self.approval {
            let (reply, result) = oneshot::channel();
            if answer.send(Verdict::Pending(result)).is_err() {
                return;
            }
            Some(Review {
                expires: Instant::now() + REVIEW,
                answer: reply,
            })
        } else {
            if answer.send(Verdict::Accept).is_err() {
                return;
            }
            self.consumed(invite);
            None
        };
        self.serial += 1;
        self.members.push(Member {
            id: self.serial,
            invite,
            conn,
            review,
        });
    }
}

/// 验证成功前绝不打开游戏套接字。审批期间最多只占一条受总连接数限制的控制流。
pub(super) async fn admit(
    conn: &Connection,
    requests: mpsc::Sender<Attempt>,
) -> Result<SendStream> {
    let (mut tx, verdict) = timeout(AUTH, async {
        let (tx, mut rx) = conn.accept_bi().await?;
        let proof = rx.read_to_end(32).await?;
        let (answer, reply) = oneshot::channel();
        requests
            .send(Attempt {
                conn: conn.clone(),
                proof,
                answer,
            })
            .await
            .map_err(|_| anyhow::anyhow!("房间已结束。"))?;
        Ok::<_, anyhow::Error>((tx, reply.await?))
    })
    .await??;
    let allowed = match verdict {
        Verdict::Accept => true,
        Verdict::Reject => false,
        Verdict::Pending(answer) => {
            timeout(AUTH, tx.write_all(&[PENDING])).await??;
            tokio::select! {
                _ = conn.closed() => false,
                value = timeout(REVIEW, answer) => matches!(value, Ok(Ok(true))),
            }
        }
    };
    if !allowed {
        // 只返回统一的拒绝结果，不泄漏凭证是否存在或由谁撤销。
        timeout(AUTH, tx.write_all(&[0])).await??;
        tx.finish()?;
        let _ = timeout(Duration::from_secs(1), tx.stopped()).await;
        anyhow::bail!("房间未允许此次连接。");
    }
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn individual_invites_consume_and_revoke_independently() {
        let mut gate = Gate::new();
        gate.apply(Command::Issue(Ticket::Personal));
        gate.apply(Command::Issue(Ticket::Once));
        let public = [9; 32];
        let proofs: Vec<_> = gate
            .passes
            .iter()
            .map(|pass| hmac::sign(&pass.key, &public))
            .collect();
        gate.consumed(2);
        gate.consumed(3);
        assert_eq!(gate.match_pass(&public, proofs[2].as_ref()), None);
        assert_eq!(gate.match_pass(&public, proofs[1].as_ref()), Some(2));
        gate.apply(Command::Revoke(1));
        gate.apply(Command::Revoke(1));
        assert_eq!(gate.match_pass(&public, proofs[0].as_ref()), None);
        assert_eq!(gate.match_pass(&public, proofs[1].as_ref()), Some(2));
        assert_eq!(gate.passes.len(), 2);
    }
}
