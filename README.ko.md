# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**어디서든, 원하는 에이전트와 함께, 팀으로 개발하세요.**

Cielon은 AI 코딩 에이전트와 함께 개발할 수 있는 무료 오픈 소스 데스크톱 앱입니다. 내 컴퓨터에서 세션을 시작하고 팀원을 초대해 작업을 검토하세요. 에이전트를 바꿔도 같은 대화에서 작업을 이어갈 수 있습니다.

Cielon은 [Zeron](https://github.com/zeronsh/zeron)을 포크해 독립적으로 개발하는 프로젝트입니다. 프로젝트의 기반을 마련해 주신 Wing과 Zeron 기여자 여러분께 감사드립니다.

*[English](README.md) | [简体中文](README.zh-CN.md) | 한국어 | [日本語](README.ja.md) | [Español](README.es.md)*

[cielon.dev](https://cielon.dev) · [문서](https://cielon.dev/docs) ([저장소](docs/README.md)) · [Mac용 Cielon Community 설치](https://cielon.dev/community) · [소스에서 빌드](community/README.md#build-a-local-preview)

## 세션을 공유하고 협업하는 방법

조직에서 세션 공유를 허용하면 팀원을 **Viewer**로 초대할 수 있습니다. Viewer는 대화 전체를 읽고 댓글을 달 수 있습니다. 댓글은 에이전트에게 자동으로 전달되지 않습니다.

예를 들어 Claude Code가 결제 재시도 기능을 추가하는 동안 팀원이 이런 질문을 남겼다고 가정해 보세요.

> 결제는 성공했는데 응답만 유실된 거라면, 재시도할 때 고객에게 두 번 청구되지 않을까요?

**Review in composer**를 선택하면 댓글이 입력창에 초안으로 복사됩니다. “응답이 유실되는 상황을 재현하고, 재시도해도 한 번만 청구되는지 확인해 줘”라고 고쳐서 Claude Code에 보내거나 같은 대화에서 Codex로 전환해 요청할 수 있습니다.

로컬 세션에서 **Driver** 권한을 받은 팀원은 내 AI 계정으로 지시를 보낼 수 있습니다. 에이전트는 내 컴퓨터에서 명령을 실행하고 파일을 변경할 수 있습니다. 승인 요청에는 세션 소유자인 나만 응답할 수 있습니다.

## 소스에서 Cielon 실행하기

[개발 환경 설정 안내](CONTRIBUTORS.md#setup)에 따라 운영체제에 필요한 도구를 설치한 뒤 엔진을 빌드하고 데스크톱 앱을 실행하세요. 엔진의 내부 Cargo 패키지 이름은 여전히 `zeron`입니다.

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

모의 에이전트를 사용해 보려면 앱을 실행하기 전에 `ZERON_ZGX_MOCK=1`을 설정하세요. 다른 옵션은 [데스크톱 앱 안내서](apps/zgx/README.md#running-it)에서 확인할 수 있습니다.

### Linux에서 헤드리스 모드로 실행하기

저장소 루트에서 다음 명령을 실행하면 창을 열지 않고 엔진을 시작할 수 있습니다. 이 예제에서는 이미 설치된 앱과 동시에 실행할 수 있도록 별도의 데이터 디렉터리와 포트를 사용합니다.

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## 로컬 사용 및 선택적 동기화

로컬에서는 Cielon 계정 없이 작업할 수 있습니다. 에이전트에 따라 별도의 계정과 인터넷 연결이 필요할 수 있습니다. Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Oh My Pi, Antigravity, Muse Code, fx 등을 지원합니다.

동기화를 켜면 다른 기기에서도 세션의 진행 상황을 확인할 수 있습니다. 같은 계정으로 로그인한 기기는 서로의 작업 공간에 있는 파일을 읽고 쓸 수 있으므로 신뢰하는 기기에서만 로그인하세요. 소스에서 빌드한 앱은 로컬에서 실행됩니다. 로그인하려면 Cielon 서비스를 설정하세요.

## 기여하기

팀과 더 편하게 협업할 아이디어가 있나요? [기여 가이드](CONTRIBUTORS.md)와 [아키텍처 개요](ARCHITECTURE.md)를 살펴보세요.

[MIT 라이선스](LICENSE) · [제3자 고지 사항](THIRD_PARTY_NOTICES.md)
