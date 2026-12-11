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
- [x] Árbol ISOBMFF completo de `OSV-001` y `LRF-001` verificado (2×`hvc1` 3840×3840 10-bit @ 29.97fps, `mp4a`, 2×`djmd`, 2×`dbgi`, `udta`, `camd`).
- [x] Schemas Protobuf oficiales (`dvtm_oqb101.proto`, `dvtm_library.proto`) extraídos de `oqb101_proto.dll` / `library_proto.dll` y decodificados sobre `OSV-001` (calibración `PanoDewarpParams` + cuaterniones IMU a 1000 Hz confirmados).
- [x] Stack y arquitectura definidos: **Rust** (`ADR-004`) con **doble backend seleccionable CUDA / No-CUDA** (`ADR-005`, ref. `Kemerd/OpenOSV`).
- [ ] Validar `OSV-002..008` y verificar la ecuación matemática exacta de `lens_model = 8.0` + sincronización IMU (`stitch_with_sym.dll` / `dual_fisheye_video_eis_win.dll` / `Kemerd/OpenOSV`).
- [ ] Elegir framework UI en Rust e iniciar el workspace en `app/`.

## Progreso reciente
- **2026-12-11**:
  - Se diseñó e inicializó la arquitectura completa del repositorio (`AGENTS.md`, `docs/`, `samples/`, `external/`, `research/`, `tools/`, `app/`).
  - Se clonó `morluto/rea` en `external/rea/`.
  - Se inventarió `E:\DJI Studio\1.0.0.25947\` (`APP-001`) y las 8 muestras `.OSV`/`.LRF` en `D:\DCIM\CAM_001\`.
  - Se extrajeron `dvtm_oqb101.proto` y `dvtm_library.proto` mediante [extract_proto_descriptors.py](../../research/scripts/extract_proto_descriptors.py) y se decodificaron `djmd` + `udta` + `camd` en `OSV-001` con [inspect_osv_payloads.py](../../research/scripts/inspect_osv_payloads.py) y [decode_osv_proto.py](../../research/scripts/decode_osv_proto.py).
  - Se registraron las decisiones de usar **Rust** (`ADR-004`) y **CUDA + No-CUDA seleccionable** (`ADR-005`, ref. `Kemerd/OpenOSV`).

## Próximos pasos inmediatos
1. **Desentrañar `lens_model = 8.0` y el stitching/EIS**: inspeccionar `stitch_with_sym.dll` y `dual_fisheye_video_eis_win.dll` (y comparar con `Kemerd/OpenOSV`) para obtener la fórmula matemática exacta de proyección dual-fisheye, costura y aplicación de `IMU_attitude_after_fusion` + rolling shutter (`sensor_readout_time`, `ITD_value`, `LRO_value`).
2. **Consolidar `docs/spec/`**: pasar el esquema validado de `.osv` (`osv-container-spec.md`) y calibración/IMU (`calibration-imu-spec.md`) tras cruzarlo con `OSV-002..008`.
3. **Diseñar e iniciar el workspace Rust en `app/`**: definir framework UI (`egui`/`eframe`, `iced`, `tauri`, etc.) y crear el esqueleto de crates (`osv-demux`, `osv-imu`, `osv-render-core`, `osv-backend-cuda`, `osv-backend-wgpu`, `osv-app`).

## Bloqueos / Dependencias actuales
- `ffmpeg`/`ffprobe`, `jadx` y `ghidra` no están en el `PATH` global (aunque DJI Studio incluye `avcodec-61.dll`/`avformat-61.dll` y Python `3.14.10` + Node `v26.13.0` funcionan). Usar `npm.cmd`/`npx.cmd` en PowerShell por la `ExecutionPolicy` de `npm.ps1`.
