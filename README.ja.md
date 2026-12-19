# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**チームで開発を。好きなエージェントと、どこからでも。**

Cielon は、AI コーディングエージェントと一緒に開発するための無料のオープンソースデスクトップアプリです。手元のパソコンでセッションを始め、チームメイトをレビューに招待できます。エージェントを切り替えても、同じスレッドで作業を続けられます。

Cielon は [Zeron](https://github.com/zeronsh/zeron) から派生し、独立して開発を続けているプロジェクトです。土台を築いてくださった Wing さんと Zeron のコントリビューターの皆さんに感謝します。

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | 日本語 | [Español](README.es.md)*

[cielon.dev](https://cielon.dev) · [ドキュメント](https://cielon.dev/docs) ([リポジトリ内](docs/README.md)) · [Mac 版 Cielon Community をインストール](https://cielon.dev/community) · [ソースからビルド](community/README.md#build-a-local-preview)

## セッションを共有して作業する

組織で共有が許可されていれば、チームメイトを **Viewer** として招待できます。Viewer はスレッドの全履歴を読み、コメントを残せます。コメントが自動でエージェントに送られることはありません。

たとえば、Claude Code が決済処理にリトライ機能を追加しているとき、チームメイトからこんな質問が届いたとします。

> 決済自体は成功していて、応答だけが失われた場合、リトライすると二重に請求してしまいませんか？

**Review in composer** を選ぶと、コメントが入力欄に下書きとしてコピーされます。「応答が失われた状況を再現して、リトライしても請求が一度だけで済むことを確認して」と書き換えて、Claude Code に送りましょう。同じスレッドで Codex に切り替えて依頼することもできます。

ローカルセッションで **Driver** 権限を付与された人は、あなたの AI アカウントで指示を送れます。エージェントはあなたのパソコンでコマンドを実行したり、ファイルを変更したりできます。承認リクエストに応答できるのはあなただけです。

## ソースから Cielon を起動する

[開発環境のセットアップ手順](CONTRIBUTORS.md#setup)に従って必要なツールをインストールし、エンジンをビルドしてデスクトップアプリを起動します。エンジンの内部 Cargo パッケージ名は引き続き `zeron` です。

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

模擬エージェントを試すには、アプリの起動前に `ZERON_ZGX_MOCK=1` を設定します。その他のオプションは[デスクトップアプリのガイド](apps/zgx/README.md#running-it)をご覧ください。

### Linux でのヘッドレス実行

リポジトリのルートで次のコマンドを実行すると、画面を開かずにエンジンを起動できます。インストール済みのアプリと同時に使えるよう、データディレクトリとポートを分けています。

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## ローカルでの利用と任意のデバイス間同期

ローカルで作業する場合、Cielon のアカウントは不要です。エージェントによっては、別途アカウントやインターネット接続が必要です。Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Oh My Pi、Antigravity、Muse Code、fx などに対応しています。

同期を有効にすると、別のデバイスからセッションの進捗を確認できます。同じアカウントでサインインしたデバイスは互いのワークスペースのファイルを読み書きできるため、信頼できるデバイスでのみサインインしてください。ソースからビルドした場合はローカルで動作します。サインインには Cielon サービスの設定が必要です。

## 開発に参加する

チームでの作業をもっと便利にするアイデアがあれば、[コントリビューションガイド](CONTRIBUTORS.md)と[アーキテクチャの概要](ARCHITECTURE.md)をご覧ください。

[MIT ライセンス](LICENSE) · [サードパーティに関する表記](THIRD_PARTY_NOTICES.md)
