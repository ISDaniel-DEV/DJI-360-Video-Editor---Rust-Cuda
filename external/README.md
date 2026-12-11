# Herramientas y Repositorios Externos (`external/`)

Esta carpeta contiene repositorios de terceros clonados localmente como apoyo para ingeniería inversa (ignorados en Git; solo se versiona este `README.md`).

## Repositorios instalados

- **`external/rea/`** — [morluto/rea](https://github.com/morluto/rea.git) (*REA: Reverse Engineer Anything*): suite y servidor MCP/CLI para analizar binarios nativos, APKs Android, apps Electron/JS, ensamblados .NET y firmware (integración con Ghidra, IDA, Hopper, Frida, etc.).
  - Para actualizarlo: `git -C external/rea pull`
  - Para configurarlo como MCP / agente: consultar [external/rea/README.md](rea/README.md) (p. ej. `npx rea-agents setup`).
