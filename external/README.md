# Herramientas y Repositorios Externos (`external/`)

Esta carpeta contiene repositorios de terceros clonados localmente como apoyo para ingeniería inversa (ignorados en Git; solo se versiona este `README.md`).

## Repositorios instalados

- **`external/rea/`** — [REA: Reverse Engineer Anything](rea/README.md). Toolkit local con CLI y MCP para investigar binarios nativos, APKs Android, apps Electron/JavaScript, ensamblados .NET y firmware.
  - En ReverseDJI, úsalo cuando aporte evidencia sobre DJI Studio. La inspección estática permite inventariar imports PE y objetos GPU embebidos. Con un proveedor nativo compatible, permite seguir símbolos, referencias y llamadas, y recuperar ensamblador o pseudocódigo de rutinas de stitching, proyección y estabilización.
  - Consulta los [objetivos y proveedores](rea/docs/reference/supported-targets.md). Si la CLI ya está disponible, `rea capabilities --json` lista las capacidades y `rea doctor --provider ghidra --json` comprueba ese proveedor. La guía de [instalación](rea/docs/getting-started/installation.md) explica cómo registrar la integración y configurar los proveedores.
  - Conserva los resultados junto a la evidencia de `APP-001` en la documentación de investigación. Usa los inspectores de `research/scripts/` para los átomos, Protobuf y fotogramas de las muestras `.osv`.
