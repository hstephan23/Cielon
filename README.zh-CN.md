# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**随时随地，与你选择的智能体和团队一起开发。**

Cielon 是一款免费、开源的桌面应用，让你和团队一起使用 AI 编程智能体。你可以在自己的电脑上发起会话，邀请同事参与审阅，也可以在同一条对话中切换智能体。

Cielon 是 [Zeron](https://github.com/zeronsh/zeron) 的独立分支。感谢 Wing 和所有为 Zeron 做出贡献的开发者，让 Cielon 成为可能。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

[cielon.dev](https://cielon.dev) · [文档](https://cielon.dev/docs)（[仓库内](docs/README.md)） · [安装 Mac 版 Cielon Community](https://cielon.dev/community) · [从源码构建](community/README.md#build-a-local-preview)

## 如何在会话中协作

如果组织允许共享会话，你可以邀请同事以**查看者**身份加入。查看者可以阅读完整的对话记录并发表评论，评论不会自动发送给智能体。

假设 Claude Code 正在为支付流程添加重试机制，同事提出了一个问题。

> 如果支付已经成功，只是响应丢了，再试一次会不会重复扣款？

选择**在输入框中审核**，把评论复制到草稿中。你可以将它改写为「模拟响应丢失的情况，验证重试后只扣款一次」，然后发给 Claude Code，也可以在同一条对话中切换到 Codex。

如果你授予同事本地会话的**驾驶者**权限，对方就可以使用你的 AI 账号发送指令。智能体可以在你的电脑上执行命令、修改文件。只有你能处理审批请求。

## 从源码运行 Cielon

先按[开发环境配置指南](CONTRIBUTORS.md#setup)安装当前平台所需的依赖，再编译引擎并启动桌面应用。引擎的内部 Cargo 包仍名为 `zeron`。

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

如需体验模拟智能体，请在启动应用前设置 `ZERON_ZGX_MOCK=1`。更多选项请参阅[桌面应用指南](apps/zgx/README.md#running-it)。

### Linux 无界面模式

在仓库根目录运行以下命令即可启动无界面引擎。这里使用独立的数据目录和端口，方便与已安装的版本同时运行。

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## 本地使用与多设备同步

在本地使用时无需 Cielon 账号。你选择的智能体可能需要单独的账号和网络连接。支持的智能体包括 Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Oh My Pi、Antigravity、Muse Code 和 fx。

开启同步后，可以在另一台设备上查看会话进展。请只在你信任的设备上登录，因为登录同一账号的设备可以互相读写工作区中的文件。从源码构建的应用默认在本地运行。登录前需要配置 Cielon 服务。

## 参与贡献

有改善团队协作的想法？欢迎阅读[贡献指南](CONTRIBUTORS.md)和[架构概览](ARCHITECTURE.md)。

[MIT 许可证](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md)
