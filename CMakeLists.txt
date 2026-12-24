cmake_minimum_required(VERSION 3.22)
# 版本只维护在 Cargo.toml。直接读取当前包的元数据，避免误取依赖的版本号。
find_program(KO_CARGO cargo REQUIRED)
execute_process(
    COMMAND "${KO_CARGO}" metadata --format-version 1 --no-deps --locked
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    OUTPUT_VARIABLE KO_METADATA
    # Cargo 输出始终使用 UTF-8，中文 Windows 的默认代码页会破坏 JSON 字符串。
    ENCODING UTF-8
    COMMAND_ERROR_IS_FATAL ANY)
string(JSON KO_VERSION GET "${KO_METADATA}" packages 0 version)
# CMake、Windows 版本资源和 macOS 应用清单使用相同的三段数字版本。
if(NOT KO_VERSION MATCHES "^[0-9]+[.][0-9]+[.][0-9]+$")
    message(FATAL_ERROR "KoLauncher 的版本号应使用 主版本.次版本.修订号")
endif()
project(KoLauncher VERSION "${KO_VERSION}" LANGUAGES NONE)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml")

# 登录使用公开的应用标识。CurseForge 来源由桌面端在运行时选择，无需传递构建参数。
set(KO_CLIENT_ID "" CACHE STRING "Microsoft Entra public application ID")

# 本机构建只在 CMake 缓存记录公钥文件路径，发布工作流仍直接传入公钥环境变量。
set(KO_UPDATE_PUBLIC_KEY_FILE "" CACHE FILEPATH "Ed25519 更新公钥文件（64 位十六进制文本）")
set(KO_UPDATE_ENV "")
if(KO_UPDATE_PUBLIC_KEY_FILE)
    # 公钥变更时重新配置。文件缺失或格式异常时停止构建，保留上次可运行的程序。
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${KO_UPDATE_PUBLIC_KEY_FILE}")
    file(READ "${KO_UPDATE_PUBLIC_KEY_FILE}" KO_UPDATE_KEY LIMIT 67)
    string(STRIP "${KO_UPDATE_KEY}" KO_UPDATE_KEY)
    string(LENGTH "${KO_UPDATE_KEY}" KO_UPDATE_KEY_LENGTH)
    if(NOT KO_UPDATE_KEY_LENGTH EQUAL 64 OR NOT KO_UPDATE_KEY MATCHES "^[0-9a-fA-F]+$" OR KO_UPDATE_KEY MATCHES "^0+$")
        message(FATAL_ERROR "请指定有效的 Ed25519 原始公钥十六进制文件")
    endif()
    set(KO_UPDATE_ENV "KO_UPDATE_PUBLIC_KEY=${KO_UPDATE_KEY}")
endif()

# Cargo 在构建树内管理增量缓存。只有成功链接后才替换运行目录中的主程序。
set(KO_TARGET "${CMAKE_BINARY_DIR}/cargo" CACHE PATH "Cargo 编译缓存目录")
set(KO_OUTPUT "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}")
if(NOT KO_OUTPUT)
    set(KO_OUTPUT "${CMAKE_BINARY_DIR}")
endif()

# 直接使用 Cargo 为本机生成的文件名。即使没有启用 C/C++，Windows 也应取带后缀的文件。
set(KO_EXE "kolauncher")
if(WIN32)
    string(APPEND KO_EXE ".exe")
endif()

# 让 Cargo 根据源码和锁文件判断是否需要重新构建，再把最新主程序同步到固定的预览目录。
add_custom_target(kolauncher ALL
    COMMAND "${CMAKE_COMMAND}" -E env
        "KO_CLIENT_ID=${KO_CLIENT_ID}"
        ${KO_UPDATE_ENV}
        "CARGO_TARGET_DIR=${KO_TARGET}"
        "${KO_CARGO}" build --release --locked
    COMMAND "${CMAKE_COMMAND}" -E make_directory "${KO_OUTPUT}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${KO_TARGET}/release/${KO_EXE}" "${KO_OUTPUT}/${KO_EXE}"
    WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}"
    USES_TERMINAL VERBATIM)

# 安装清单明确列出主程序和 Linux 桌面入口，避免带入运行目录里保留的其他文件。
# 纯 Cargo 项目没有 CMake 编译器 ABI，提前指定标准库目录以免 GNUInstallDirs 误报架构缺失。
set(CMAKE_INSTALL_LIBDIR lib CACHE STRING "安装库目录")
include(GNUInstallDirs)
install(PROGRAMS "${KO_OUTPUT}/${KO_EXE}" DESTINATION ${CMAKE_INSTALL_BINDIR})
# 单独执行安装时也提供软件许可与品牌条款。日常构建仍只更新预览目录的主程序。
install(FILES LICENSE LICENSING.md DESTINATION "${CMAKE_INSTALL_DATADIR}/doc/kolauncher")
if(UNIX AND NOT APPLE)
    install(FILES assets/ko.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps RENAME kolauncher.svg)
    install(FILES assets/kolauncher.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
endif()
