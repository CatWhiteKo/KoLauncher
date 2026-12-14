cmake_minimum_required(VERSION 3.22)
project(KoLauncher VERSION 0.1.0 LANGUAGES CXX)

# 原生桌面客户端只使用 Qt Widgets，不引入浏览器、QML 引擎和额外运行时。
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
if(MSVC)
    add_compile_options(/utf-8 /permissive-)
endif()
find_package(Qt6 6.4 REQUIRED COMPONENTS Core Widgets Network Svg)
find_package(Qt6Keychain QUIET)
# 通过受维护的 libarchive 解析整合包 ZIP 和加载器安装包，不调用外部解压程序。
find_package(LibArchive REQUIRED)

# 将下载、账号和启动逻辑与界面解耦；上游代码直接参与编译。
add_library(ko_core STATIC
    src/Installer.cpp src/Microsoft.cpp src/LoginCallback.cpp src/Vanilla.cpp src/CursePack.cpp
    src/ModLoader.cpp src/ForgeLoader.cpp
    third_party/mmc/settings/INIFile.cpp
    third_party/mmc/minecraft/Rule.cpp third_party/mmc/minecraft/OpSys.cpp)
target_include_directories(ko_core PUBLIC src third_party/mmc)
target_link_libraries(ko_core PUBLIC Qt6::Core Qt6::Network PRIVATE LibArchive::LibArchive)

# KoLauncher 的公共客户端 ID 可随桌面程序发布。独立构建可用 -DKO_CLIENT_ID 指定自己的注册。
# 空的缓存值或未设置的 CI 变量均使用项目注册，避免各平台构建出无法登录的空 ID。
if(NOT DEFINED KO_CLIENT_ID OR KO_CLIENT_ID STREQUAL "")
    set(KO_CLIENT_ID "07381f10-d65c-4d3e-bf29-39d9fe065616" CACHE STRING "Microsoft Entra public application ID" FORCE)
endif()
# 统一密钥环中使用的大小写，先检查 GUID 的分组和字符，再将值传给认证模块。
string(TOLOWER "${KO_CLIENT_ID}" KO_CLIENT_ID)
string(REGEX REPLACE "[0-9a-f]" "#" KO_ID_SHAPE "${KO_CLIENT_ID}")
if(NOT KO_ID_SHAPE STREQUAL "########-####-####-####-############" OR
   KO_CLIENT_ID STREQUAL "00000000-0000-0000-0000-000000000000")
    message(FATAL_ERROR "KO_CLIENT_ID 必须是有效的 Microsoft Entra 应用程序（客户端）ID")
endif()
target_compile_definitions(ko_core PRIVATE KO_CLIENT_ID="${KO_CLIENT_ID}")

qt_add_executable(kolauncher WIN32 MACOSX_BUNDLE
    src/main.cpp src/Window.cpp src/WindowFrame.cpp src/Design.cpp src/Library.cpp src/SignIn.cpp
    src/CurseForge.cpp src/CurseKey.cpp src/CursePage.cpp)
qt_add_resources(kolauncher "scenery" PREFIX "/"
    FILES assets/ko.svg assets/valley.png assets/sky.png assets/forge.png assets/launcher.qss
          assets/fox.svg assets/world.svg assets/chest.svg assets/camera.svg assets/book.svg)
target_link_libraries(kolauncher PRIVATE ko_core Qt6::Widgets Qt6::Svg)
target_compile_definitions(kolauncher PRIVATE KO_VERSION="${PROJECT_VERSION}")
if(TARGET Qt6Keychain::Qt6Keychain)
    target_link_libraries(kolauncher PRIVATE Qt6Keychain::Qt6Keychain)
    target_compile_definitions(kolauncher PRIVATE KO_KEYCHAIN)
endif()
set_target_properties(kolauncher PROPERTIES
    MACOSX_BUNDLE_BUNDLE_NAME "KoLauncher"
    MACOSX_BUNDLE_GUI_IDENTIFIER "org.kolauncher.desktop"
    MACOSX_BUNDLE_BUNDLE_VERSION "${PROJECT_VERSION}"
    MACOSX_BUNDLE_SHORT_VERSION_STRING "${PROJECT_VERSION}")

# 平台原生图标与应用包元数据不依赖运行时 SVG 插件。
if(WIN32)
    enable_language(RC)
    target_sources(kolauncher PRIVATE assets/launcher.rc)
    target_include_directories(kolauncher PRIVATE assets)
elseif(APPLE)
    set_source_files_properties(assets/ko.icns PROPERTIES MACOSX_PACKAGE_LOCATION Resources)
    target_sources(kolauncher PRIVATE assets/ko.icns)
    set_target_properties(kolauncher PROPERTIES MACOSX_BUNDLE_ICON_FILE ko.icns OUTPUT_NAME KoLauncher)
endif()

# 原生包与 Linux 系统安装遵循相同的资源布局。
include(GNUInstallDirs)
install(TARGETS kolauncher BUNDLE DESTINATION . RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES third_party/mmc/COPYING.md third_party/mmc/NOTICE.md third_party/mmc/LICENSE DESTINATION ${CMAKE_INSTALL_DOCDIR})
if(UNIX AND NOT APPLE)
    install(FILES assets/ko.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps RENAME kolauncher.svg)
    install(FILES assets/kolauncher.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
endif()
