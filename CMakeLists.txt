cmake_minimum_required(VERSION 3.22)
project(KoLauncher VERSION 0.1.0 LANGUAGES NONE)

# CMake 负责调度和安装。应用与实例格式支持由 Cargo 一起编译，不探测额外的编译器。
find_program(KO_CARGO cargo REQUIRED)

# 登录使用公开的应用标识。CurseForge 来源由桌面端在运行时选择，无需传递构建参数。
set(KO_CLIENT_ID "" CACHE STRING "Microsoft Entra public application ID")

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
if(UNIX AND NOT APPLE)
    install(FILES assets/ko.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps RENAME kolauncher.svg)
    install(FILES assets/kolauncher.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
endif()
