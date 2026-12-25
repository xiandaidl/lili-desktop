# 狸狸通讯社

**一个有温度的电脑桌面**　·　Windows 11 x64　·　[0.43.3 源码说明](docs/版本/狸狸通讯社-0.43.3.md)　·　[离线复现](#离线复现)

我把自己的 Windows 11 桌面做成了一间编辑部，取名「狸狸通讯社」。点一下右侧屏幕，就能看待办。点一下桌上的本子，就能写随笔。坐在键盘后面的小狸平时陪我办公，有事等我确认时，它会举一下爪子。

**需求与设计取舍由董良负责，程序开发由 OpenAI Codex 完成。**

[![一个有温度的电脑桌面，点击查看宣传短片](docs/预览/desktop/cover.jpg)](https://github.com/xiandaidl/lili-desktop/releases/tag/v0.43.3)

**[下载宣传片《一个有温度的电脑桌面》](https://github.com/xiandaidl/lili-desktop/releases/download/v0.43.3/lili-desktop-1080p.mp4)**　1080p · 64 秒 · 24.5 MiB　｜　[源码与演示](https://github.com/xiandaidl/lili-desktop/releases/tag/v0.43.3)

片中联系人、消息和业务数据均为虚构，部分界面为演示重绘。钉钉场景演示的是回复消息，未执行 OA 审批。

> **这里分享的是自定义桌面的思路。仓库只提供源码、构建素材和演示，不提供安装包。**
>
> 这套桌面是给我自己用的。它依赖自建服务、账号授权和我的工作习惯。公开源码已移除个人联系人预设，服务地址使用示例域名。即使编译成功，也无法直接使用片里的整套在线功能。
>
> 如果要做一个属于自己的桌面，可以先想两个问题。你会把每天要用的东西放在哪里？哪些信息值得一直看见，哪些只在你点开时出现？

## 把常用的东西放在顺手的位置

![清晨的狸狸通讯社，左下是工作台，右侧是待办屏，右下是随笔本](docs/预览/desktop/desk.jpg)

左侧留给 Windows 应用图标。左下的平板打开小狸工作台，消息、工作日记和总结都从这里进。右边的屏幕显示还剩几件事，点开才展开任务详情。顶部的灵动岛平时显示时间、天气和提醒，展开后能看网络状态和 AI 额度。

桌上的物件各自独立。待办数量变了，屏幕上的内容会跟着更新。小狸忙起来会低头敲键盘。到了晚上，窗外暗下来，侧上方那盏灯才亮。

![夜晚的编辑部，小狸提醒喝口水，歇一歇](docs/预览/desktop/night.jpg)

## 灵感来源与特别致谢

编辑部的灵感来自《崩坏：星穹铁道》二相乐园里的[「狸狸通信」和《狸狸周刊》杂志社](https://bbs.mihoyo.com/sr/wiki/content/7513/detail?bbs_presentation_style=no_header)。看着那群忙着上班、偶尔也想溜号的小家伙，我也想在自己的 Windows 桌面上开一间编辑部。

*这是个人自制项目，与游戏官方无合作关系。*

**灵动岛的设计与交互完全参考了[岛仔（Daozai）](https://github.com/Renly1994/xiaotang-daozai)。** 特别感谢原作者「小唐的Token」和岛仔的贡献者们。

我很喜欢岛仔的两个细节。鼠标靠近时，岛上的眼睛会跟着看过来。鼠标刚离开时，面板会等一下再收起，给手滑的人留一点时间。这些小动作，正是我想带到狸狸通讯社里的东西。

狸狸通讯社改编了[岛仔 v0.6.79](https://github.com/Renly1994/xiaotang-daozai/tree/e588c812f66773cbd2e072b6a757b8c2fb0362ac/src) 的面板动画和眼睛交互代码，直接使用了原项目的 [12 张表情序列图](https://github.com/Renly1994/xiaotang-daozai/tree/e588c812f66773cbd2e072b6a757b8c2fb0362ac/assets/pet/expressions)。源码中保留[岛仔的版权声明和 MIT 许可全文](src/floating/DAOZAI-LICENSE.txt)。

**微信私聊读取依赖开源项目 [wx-cli](https://github.com/jackwener/wx-cli-again)。** 感谢 [@jackwener](https://github.com/jackwener) 和项目贡献者提供本地查询工具。这里使用 [0.6.4 版命令行接口](https://github.com/jackwener/wx-cli-again/tree/01f71f8)，由小狸完成联系人分类、日回顾和单条消息转待办。该工具采用 [Apache-2.0](https://github.com/jackwener/wx-cli-again/blob/01f71f8/LICENSE)，需单独安装。

## 一场摄影展，怎么从聊天走进周报

我是一名老师。拿短片里的校园摄影展来说，场地在钉钉里敲定，展板送达时间在微信里确认，剩下的事记在 Google Tasks。以前到了周五，要写下这周做了什么，我得把这几个地方重新翻一遍。

**09:20 · 先把时间约好**

钉钉上有人问，周四下午能不能带学生来布展。我从屏幕顶部的灵动岛点开提醒，在审批台写下「可以，周四下午两点，我带学生过来」。发送前，小狸把收件人和回复内容一起摆在我面前，等我确认。

**10:15 · 有一句话，得留到下午再办**

微信里又有人问，周五要用的 12 块展板，什么时候能送到展厅？这事还得找人核实。我只选中这一条消息，写下「确认摄影展展板送达时间」，选清单、定日期，核对后再放进 Google Tasks。

| 钉钉 · 确认准备发给谁、说什么 | 微信 · 只挑出需要跟进的那一句 |
| --- | --- |
| ![核对钉钉回复](docs/预览/desktop/reply.jpg) | ![从单条微信消息转待办](docs/预览/desktop/wechat.jpg) |

我把两个动作分开了。**转待办针对一条消息，工作或日常的分类针对一个人。** 创建任务时，只提交我确认过的任务内容，不自动附上聊天原文和联系人。

**21:30 · 晚上再看，今天到底做成了什么**

展板的送达时间已经确认，周四带学生布展还没发生。写总结时，我希望这两件事能放在「校园摄影展筹备」下面，也希望它们的进度分得清楚。

| 下午 · 在待办里勾掉已完成的事 | 晚上 · 按事项回看进展和约定 |
| --- | --- |
| ![在 Google Tasks 完成展板送达时间的确认](docs/预览/desktop/done.jpg) | ![摄影展工作总结和引用依据](docs/预览/desktop/report.jpg) |

**工作日记按时间保留经过，工作总结按事项整理进展。**

手动生成时，我先在本机预览来自钉钉、Google Tasks、Codex、工作微信和随笔的摘录，再决定把哪些材料交给在线模型。报告里有编号，觉得哪句话不对，就沿着编号回去查。

## 自定义桌面是怎么做的

如果从头再做一次，我会从桌上的随笔本开始。先让它出现在图标下面，点击时能写字，关掉再打开还能找回上次写的内容。等这个动作顺手了，再往旁边放一块待办屏。

### 让图标和桌面上的物件各管各的

程序用 Rust 调用 Win32，先检查 Explorer 的桌面窗口和图标层，再把场景放在图标下方。鼠标点击通过 `WM_INPUT` 识别，先排除其他窗口、桌面图标和拖动，再判断点中了哪个物件。这样，把一个快捷方式拖到随笔本上，双击仍然打开快捷方式。

这部分最依赖系统环境。当前挂载针对 **Windows 11 单屏**，依赖 Explorer 的窗口层次。遇到不支持的布局时，先用离线预览检查画面。

[桌面层检查](src/desktop.rs) · [点击识别](src/desktop/office_input.rs) · [Explorer 重启处理](src/main.rs)

### 让待办屏倾斜，字形保持原样

右边的屏幕有自己的坐标系。在这块矩形里，用 Direct2D 画边框与状态块，用 DirectWrite 排文字。外框和内容一起旋转 −9°，允许屏幕边缘伸出画面。数字和文字跟着转，宽高比例不变。点击时再把鼠标位置换回屏幕内的坐标。

[屏幕外框](src/actor/office/bezel.rs) · [文字、旋转与命中判断](src/actor/office/screen.rs)

### 让小狸、灯光和窗景分别变化

小狸有空闲、打字、举爪三种主要姿态。打字时，每只袖子都绕着肘部转动，两只爪子分别控制按下和回弹的时机。加载素材时只缓存手臂附近的小块图像，就能让双爪交替敲键盘。

动作、衣服、台灯和窗景分层绘制。举爪提示确认时仍能保留当前光线，切换夜景也不用为每种姿态重画一套桌面。电池供电或节电时减少动画，保留静态姿势。

[场景合成](src/actor/office.rs) · [打字动作](src/actor/office/typing.rs) · [昼夜光照](src/actor/office/lighting.rs) · [天气](src/weather.rs)

### 从一条消息到一份可核对的总结

[本机归档](archive/) 通过 rusqlite 使用 Windows 自带的 SQLite。接入的消息先在本机整理。把一条消息转为待办时，用户确认过的内容进入[任务队列](archive/src/tasks/queue.rs)。写总结时，程序单独为选中的[材料编号](src/reports/material.rs)，再由[报告中心](src/reports/center.rs)处理预览、生成与历史查询。

工作日记保留时间线，日报按日、周报按 ISO 周年和周次、月报按月归档。同类同周期显示最近一次成功生成的版本。想回看某一段时间，可以另外选日期范围。

## 离线复现

**只看桌面效果，可以跳过业务接入。** 建议先在 Windows 11 x64 安装 Git、PowerShell 7、Rust MSVC 工具链、Visual Studio C++ 生成工具和 Windows SDK。首次构建需要下载 Cargo 依赖，离线预览无需登录任何业务账号。请在已加载 x64 MSVC 环境的开发者 PowerShell 中运行以下命令。

```powershell
git clone https://github.com/xiandaidl/lili-desktop.git
Set-Location lili-desktop
pwsh -NoProfile -File scripts/check-preview.ps1
```

[检查脚本](scripts/check-preview.ps1) 会运行归档与桌面测试、生成画面，并检查隐藏的灵动岛窗口能否正常创建和退出。它不会接管系统桌面。成功后终端打印输出目录，在其下的 `out/office-v05/` 查看 `idle.png`、`typing.png`、`wave.png` 等校样。

只想反复调整画面时，在仓库根目录运行下面两行，图片会写到当前目录的 `out/office-v05/`。

```powershell
cargo build --locked --release
.\target\release\shanhe-preview.exe --office --check-actor
```

如果编译时出现 `Windows SDK winsqlite3.lib`，请检查 Windows SDK 是否装好，以及当前终端的 `LIB` 是否包含 SDK 的 x64 库目录。[归档构建脚本](archive/build.rs) 会从那里查找系统 SQLite 的导入库。

### 接入自己的数据

| 入口 | 复现时要准备什么 |
| --- | --- |
| 钉钉与 Google Tasks | 公开版使用保留域名 `example.invalid`，需要自行实现服务并配置地址。归档只读、卡片操作和任务读写使用独立凭据，服务端与账号需要自行准备。 |
| 微信私聊 | 默认关闭。只读调用本机 wx-cli 的 JSON 接口，无需 MCP。新联系人默认归日常，工作联系人须手动指定。启用后只记之后的个人私聊，排除群聊和公众号。 |
| 工作总结 | 本机 Codex CLI 登录并能使用本版指定的 GPT-6.3-Astra。手动生成先预览，自动总结需单独开启，两者都会使用账号额度。工作微信另行授权，日常私聊不参与，随笔逐篇选择。 |
| 时间与天气 | 时间来自本机，天气实况需要配置和风天气服务与地点。 |

微信接入还有一处容易忽略的限制。[读取模块](src/wechat/reader.rs) 会检查 `%LOCALAPPDATA%\wx-cli\wx.exe` 的 SHA-256。即使版本相同，自行编译的文件也可能不同。复现时请先核实自己信任的构建来源，再适配 `BIN_HASH` 并重新编译小狸。程序不会代为初始化微信工具或发送微信消息。

本机数据库没有应用层加密。请使用虚构数据做开发和演示，别把个人数据库、配置或备份提交到仓库。

## 许可

本项目自主开发的代码采用 [MIT License](LICENSE)。请保留相应版权和许可声明。第三方代码、图片及外部工具的来源见[第三方声明](THIRD_PARTY_NOTICES.md)。美术资源、宣传片、配乐和音效不在代码许可范围内。

---

**董良** · 狸狸通讯社
