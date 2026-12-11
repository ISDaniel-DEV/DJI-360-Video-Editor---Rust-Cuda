# Estado del Proyecto (`PROJECT_STATE`)

> **Última actualización**: 2026-12-11
> **Fase actual**: `Fase 0 — Inicialización y preparación del entorno de investigación`

## Objetivo general
Realizar ingeniería inversa del formato de video 360° **`.osv`** de DJI y de las capacidades de edición de su aplicación original, para **reconstruir una app propia de edición de archivos `.osv` 360°**.

## Qué tenemos ahora mismo
- [x] Estructura lógica de carpetas creada (`docs/`, `samples/`, `external/`, `research/`, `tools/`, `app/`).
- [x] Sistema de contexto automático entre chats configurado (`AGENTS.md`, `docs/context/`, `.agents/skills/`).
- [x] Repositorio Git y `.gitignore` configurados para proteger contra binarios pesados.
- [x] Toolkit de ingeniería inversa `morluto/rea` clonado en `external/rea/`.
- [x] App de referencia localizada (`E:\DJI Studio\1.0.0.25947\`) y primeras muestras `.OSV`/`.LRF` localizadas (`D:\DCIM\CAM_001\`).
- [x] Primera inspección del árbol ISOBMFF de `OSV-001` y `LRF-001` completada (2×`hvc1`, `mp4a`, 2×`djmd`, 2×`dbgi`, `udta/Xtra` con `dvtm_oq101.proto`, y caja final `camd`).
- [ ] Extraer e inspeccionar los payloads de `djmd`, `dbgi`, `udta/meta/ilst`, `camd` y el esquema protobuf en `oqb101_proto.dll`.
- [ ] Consolidar especificación verificada en `docs/spec/osv-container-spec.md` y `calibration-imu-spec.md`.
- [ ] Definir el stack y arquitectura de la nueva app editora en `docs/architecture/README.md`.

## Progreso reciente
- **2026-12-11**:
  - Se diseñó e inicializó la arquitectura completa del repositorio orientada a ingeniería inversa de `.osv` 360° y reconstrucción de la aplicación editora.
  - Se clonó `https://github.com/morluto/rea.git` en `external/rea/` y se documentó en [external/README.md](../../external/README.md).
  - Se inventarió `E:\DJI Studio\1.0.0.25947\` (`APP-001`, Qt 6 + FFmpeg 7 + DLLs `mtmd_*`, `stitch_with_sym.dll`, `dual_fisheye_video_eis_win.dll`, `oqb101_proto.dll`) en [docs/reverse/app/README.md](../reverse/app/README.md).
  - Se inspeccionó `CAM_20260725182409_0033_D.OSV` (`OSV-001`) y `.LRF` (`LRF-001`) mediante [inspect_osv_atoms.py](../../research/scripts/inspect_osv_atoms.py), documentando la estructura de 7 pistas y las cajas `djmd`/`dbgi`/`camd` en [docs/reverse/format-osv/README.md](../reverse/format-osv/README.md).

## Próximos pasos inmediatos
1. **Decodificar los payloads de metadatos e IMU**: analizar `udta/meta/ilst`, `camd` y muestras del track `djmd` en `OSV-001`, además de extraer los `FileDescriptorProto` embebidos en `oqb101_proto.dll` (para tener el `.proto` oficial de `dvtm_oq101.proto`).
2. **Inspeccionar parámetros de video/lente**: revisar resolución, fps y `hvcC` de ambas pistas `hvc1` de `OSV-001` (usando `avformat-61.dll`/script Python o `ffprobe` si se instala) y verificar `stitch_with_sym.dll` / `dual_fisheye_video_eis_win.dll`.
3. **Configurar REA MCP (opcional)**: si queremos usar Ghidra/REA directamente sobre las DLLs nativas de DJI Studio, ejecutar `npx.cmd rea-agents setup` (Node `v26.13.0` ya cumple requisitos).
4. **Definir requisitos del editor MVP**: concretar en `docs/spec/app-requirements.md` plataforma objetivo y prioridades.

## Bloqueos / Dependencias actuales
- `ffmpeg`/`ffprobe`, `jadx` y `ghidra` no están en el `PATH` global (aunque DJI Studio incluye `avcodec-61.dll`/`avformat-61.dll` y Python `3.14.10` + Node `v26.13.0` funcionan). Usar `npm.cmd`/`npx.cmd` en PowerShell por la `ExecutionPolicy` de `npm.ps1`.
