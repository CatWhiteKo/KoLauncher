cmake_minimum_required(VERSION 3.22)
project(KoLauncher VERSION 0.1.0 LANGUAGES CXX)

# 仅上游 MultiMC 模块使用 C++ 和 Qt Core。桌面程序、图形、网络和业务均由 Cargo 编译。
find_package(Qt6 6.4 REQUIRED COMPONENTS Core)
find_program(KO_CARGO cargo REQUIRED)
add_library(ko_mmc SHARED
    src/mmc_bridge.cpp
    third_party/mmc/settings/INIFile.cpp
    third_party/mmc/minecraft/Rule.cpp
    third_party/mmc/minecraft/OpSys.cpp)
target_compile_features(ko_mmc PRIVATE cxx_std_20)
target_include_directories(ko_mmc PRIVATE third_party/mmc)
target_link_libraries(ko_mmc PRIVATE Qt6::Core)
set_target_properties(ko_mmc PROPERTIES CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN YES)
if(MSVC)
    target_compile_options(ko_mmc PRIVATE /utf-8 /permissive-)
endif()
if(WIN32)
    # DLL 名不含 MinGW 默认的 lib 前缀。Rust 的 raw-dylib 按 C 符号导入，无需混用两套 C++ ABI。
    set_target_properties(ko_mmc PROPERTIES PREFIX "")
endif()

# 保持原有项目的公开标识设置。密钥只存在于 Worker 的 Secret 绑定中。
set(KO_CURSEFORGE_PROXY_URL "" CACHE STRING "KoLauncher CurseForge 服务根地址（HTTPS）")
if(NOT KO_CURSEFORGE_PROXY_URL STREQUAL "" AND NOT KO_CURSEFORGE_PROXY_URL MATCHES "^https://[A-Za-z0-9.-]+(:[0-9]+)?/?$")
    message(FATAL_ERROR "KO_CURSEFORGE_PROXY_URL 必须是公开 HTTPS 根地址，不含凭据、查询或片段")
endif()
set(KO_CLIENT_ID "" CACHE STRING "Microsoft Entra public application ID")

# Cargo 在构建树内管理增量缓存。只有成功链接后才替换运行目录中的主程序。
set(KO_TARGET "${CMAKE_BINARY_DIR}/cargo" CACHE PATH "Cargo 编译缓存目录")
set(KO_OUTPUT "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}")
if(NOT KO_OUTPUT)
    set(KO_OUTPUT "${CMAKE_BINARY_DIR}")
endif()
# 单配置及多配置生成器均将本机共享库放在桌面程序旁边，开发构建不依赖系统安装。
set_target_properties(ko_mmc PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY "${KO_OUTPUT}/$<0:>"
    LIBRARY_OUTPUT_DIRECTORY "${KO_OUTPUT}/$<0:>")
set(KO_EXE "kolauncher${CMAKE_EXECUTABLE_SUFFIX}")
add_custom_target(kolauncher ALL
    COMMAND "${CMAKE_COMMAND}" -E env
        "KO_MMC_LIB_DIR=$<TARGET_FILE_DIR:ko_mmc>"
        "KO_CLIENT_ID=${KO_CLIENT_ID}"
        "KO_CURSEFORGE_PROXY_URL=${KO_CURSEFORGE_PROXY_URL}"
        "CARGO_TARGET_DIR=${KO_TARGET}"
        "${KO_CARGO}" build --release --locked
    COMMAND "${CMAKE_COMMAND}" -E make_directory "${KO_OUTPUT}"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different
        "${KO_TARGET}/release/${KO_EXE}" "${KO_OUTPUT}/${KO_EXE}"
    DEPENDS ko_mmc
    WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}"
    USES_TERMINAL VERBATIM)

# Linux 安装时将桥接库放在程序旁的私有目录，开发构建可从程序目录直接装载。
include(GNUInstallDirs)
install(PROGRAMS "${KO_OUTPUT}/${KO_EXE}" DESTINATION ${CMAKE_INSTALL_BINDIR})
install(TARGETS ko_mmc RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR} LIBRARY DESTINATION lib/kolauncher)
install(FILES third_party/mmc/COPYING.md third_party/mmc/NOTICE.md third_party/mmc/LICENSE DESTINATION ${CMAKE_INSTALL_DOCDIR})
if(UNIX AND NOT APPLE)
    install(FILES assets/ko.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps RENAME kolauncher.svg)
    install(FILES assets/kolauncher.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
endif()
