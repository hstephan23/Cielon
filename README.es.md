# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**Crea en equipo. Con cualquier agente. Desde cualquier lugar.**

Cielon es una aplicación de escritorio gratuita y de código abierto para trabajar con agentes de programación con IA. Inicia una sesión en tu equipo, invita a alguien a revisarla y cambia de agente sin abrir otro hilo.

Cielon es un proyecto independiente derivado de [Zeron](https://github.com/zeronsh/zeron). Gracias a Wing y a quienes han contribuido a Zeron por hacer posible este proyecto.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

[cielon.dev](https://cielon.dev) · [Documentación](https://cielon.dev/docs) ([en el repo](docs/README.md)) · [Instalar Cielon Community para Mac](https://cielon.dev/community) · [Compilar desde el código fuente](community/README.md#build-a-local-preview)

## Cómo funciona una sesión compartida

Si tu organización permite compartir sesiones, puedes invitar a alguien de tu equipo como **Viewer**. Podrá leer todo el hilo y dejar comentarios sin enviar nada al agente.

Imagina que Claude Code está añadiendo reintentos al proceso de pago. Quien revisa la sesión plantea una duda.

> ¿Y si el pago se procesó y solo se perdió la respuesta? ¿Podríamos cobrarle dos veces al cliente al reintentarlo?

Elige **Review in composer** para copiar el comentario en un borrador. Puedes convertirlo en una petición como *«Simula la pérdida de la respuesta y comprueba que, aunque se reintente el pago, solo se cobre una vez»*. Envíala a Claude Code o cambia a Codex en el mismo hilo.

Si concedes el rol de **Driver** en una sesión local, esa persona podrá enviar instrucciones con tu cuenta de IA. El agente podrá ejecutar comandos y modificar archivos en tu equipo. Solo tú podrás responder a las solicitudes de aprobación.

## Ejecutar Cielon desde el código fuente

Instala los [requisitos de tu plataforma](CONTRIBUTORS.md#setup), compila el motor e inicia la aplicación de escritorio. El paquete interno de Cargo del motor se sigue llamando `zeron`.

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

Para probar un agente simulado, configura `ZERON_ZGX_MOCK=1` antes de iniciar la aplicación. Encontrarás más opciones en la [guía de la aplicación de escritorio](apps/zgx/README.md#running-it).

### Modo sin interfaz gráfica en Linux

Desde la raíz del repositorio, inicia el motor sin abrir una ventana. Este ejemplo usa un directorio de datos y un puerto distintos para que el motor pueda ejecutarse junto a una copia instalada.

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## Uso local y sincronización opcional

Puedes trabajar en local sin una cuenta de Cielon. Tu agente puede requerir su propia cuenta y conexión a internet. Entre los agentes compatibles se encuentran Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Oh My Pi, Antigravity, Muse Code y fx.

Con la sincronización activada, puedes seguir una sesión desde otro dispositivo. Inicia sesión únicamente en dispositivos de confianza. Los dispositivos de una misma cuenta pueden leer y modificar los archivos de los espacios de trabajo de los demás. Las compilaciones locales requieren un servicio de Cielon configurado para iniciar sesión.

## Cómo contribuir

¿Tienes alguna idea para mejorar el trabajo en equipo? Consulta la [guía de contribución](CONTRIBUTORS.md) y la [descripción de la arquitectura](ARCHITECTURE.md).

[Licencia MIT](LICENSE) · [Avisos de terceros](THIRD_PARTY_NOTICES.md)
