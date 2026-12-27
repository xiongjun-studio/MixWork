# MixWork 0.18 Windows 试用包检查记录

[试用说明](../../docs/Windows-Trial.txt) · [x64](../desktop-v0.18/MixWork-Windows-x64-Trial.zip) · [ARM64](../desktop-v0.18/MixWork-Windows-arm64-Trial.zip) · [校验值](../desktop-v0.18/SHA256SUMS.txt)

| 内容 | 检查结果 |
| --- | --- |
| 发行版二进制 | 已检查两份 PE32+ 文件，分别为 x86-64 和 AArch64，均为 Windows GUI 子系统。已有 EXE 的 SHA-256 与原清单一致 |
| Windows 交叉编译 | 在 macOS 上对 x64、ARM64 完成 release 测试构建，生成单元测试和 daemon 测试程序。未在 Windows 执行 |
| 试用包 | 校验 ZIP、提取至中文及空格路径，逐文件比对。每个压缩包只含启动脚本、对应架构的原版 EXE、试用说明和图标库许可 |
| 数据目录 | [后台集成用例](../../src-tauri/tests/daemon.rs)在 macOS 跑通。同时打开两个带中文与空格的临时目录，分别建立数据库。甲的记录不会出现在乙，甲重启后原事项和事件校验结果一致 |
| CLI 目录 | 使用 macOS 打包服务和无外部请求的测试 CLI。两次调用各用一个独立临时目录，未继承 MIXWORK_DATA，退出后临时目录已清理 |

Windows 试用包仍需在 Windows 验证启动器、WebView2 加载、CLI 登录与进程管理、文件选择器、OCR 和关窗后台运行。EXE 未做 Authenticode 签名。试用包没有改变模型的目录访问能力。

[启动器](../../scripts/Start-MixWork.cmd) 仅为这次启动指定数据位置。应用从 [桌面入口](../../src-tauri/src/main.rs) 读取设置，后台在 [工作台目录](../../src-tauri/src/runtime.rs) 创建 SQLite 数据库。模型服务的执行位置由 [CLI 调用层](../../src-tauri/src/providers.rs) 单独指定。内置模型只获得当前授权的材料。接入第三方 CLI 时仍需信任该程序，临时目录不能隔离操作系统权限。
