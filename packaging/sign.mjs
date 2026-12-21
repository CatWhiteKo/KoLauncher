// 发布任务仅依赖 Node.js 的标准库。在内存中读取 Ed25519 私钥，不把私钥写入文件或命令行。
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { lstat, readdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseArgs } from 'node:util';

// 只签名当前版本三个平台的安装包和便携包，禁止混入其他版本、非预期附件或本机工作目录。
export function packageNames(version) {
    if (!/^[0-9]+\.[0-9]+\.[0-9]+$/.test(version)) throw new Error('需要三段数字版本号');
    const packages = [
        'Linux-x86_64.tar.gz', 'Linux-x86_64.deb',
        'Windows-x86_64.zip', 'Windows-x86_64-Setup.exe',
        'macOS-arm64.zip', 'macOS-arm64.dmg',
    ]
        .map(suffix => 'KoLauncher-' + version + '-' + suffix);
    // pacman 文件名使用小写包名，保留与 PKGBUILD 一致的 pkgrel 和架构。
    packages.push(`kolauncher-${version}-1-x86_64.pkg.tar.zst`);
    return packages;
}

// 使用标准 sha256sum 文本格式。严格以 LF 结束每行，签名覆盖原始字节及完整文件名。
export async function manifest(directory, version) {
    const files = packageNames(version);
    const found = await readdir(directory);
    if (found.length !== files.length || !files.every(name => found.includes(name))) {
        throw new Error('归档数量、版本或平台不匹配');
    }
    let sums = '';
    for (const name of files) {
        const path = join(directory, name);
        const meta = await lstat(path);
        if (!meta.isFile() || !meta.size) throw new Error('发布包缺失或为空 ' + name);
        const hash = createHash('sha256');
        for await (const chunk of createReadStream(path)) hash.update(chunk);
        sums += hash.digest('hex') + '  ' + name + '\n';
    }
    return Buffer.from(sums);
}

// 必须匹配编译时嵌入各平台程序的原始公钥。签名后立即反向校验，失败则不发布。
export function signManifest(sums, pem, publicHex) {
    if (!pem || !/^[a-fA-F0-9]{64}$/.test(publicHex)) throw new Error('缺少发布密钥或公钥格式错误');
    const key = createPrivateKey(pem);
    if (key.asymmetricKeyType !== 'ed25519') throw new Error('发布密钥必须是 Ed25519');
    const publicKey = createPublicKey(key);
    const raw = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url');
    if (!raw.equals(Buffer.from(publicHex, 'hex'))) throw new Error('发布密钥与内置公钥不匹配');
    const signature = sign(null, sums, key);
    if (!verify(null, sums, publicKey, signature)) throw new Error('本地签名验证失败');
    return signature;
}

// 只在直接调用时写入清单，避免导入模块进行内存校验时产生文件。
if (import.meta.main) {
    const { positionals: [version] } = parseArgs({ allowPositionals: true });
    const sums = await manifest('dist', version);
    const signature = signManifest(sums, process.env.KO_UPDATE_PRIVATE_KEY, process.env.KO_UPDATE_PUBLIC_KEY);
    await writeFile('dist/SHA256SUMS', sums, { flag: 'wx' });
    await writeFile('dist/SHA256SUMS.sig', signature, { flag: 'wx' });
}
