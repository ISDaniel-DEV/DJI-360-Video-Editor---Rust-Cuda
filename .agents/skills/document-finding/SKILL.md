---
name: document-finding
description: >-
  Records new reverse-engineering discoveries about .osv files, DJI 360 apps,
  lens calibration, IMU telemetry, or export pipelines into docs/reverse/ and
  promotes verified schemas into docs/spec/. Use whenever analyzing samples,
  binaries, shaders, or metadata.
---

# Document Finding (Registro de Hallazgos)

Estandariza cómo se documentan los descubrimientos de ingeniería inversa en **ReverseDJI**.

## Dónde escribir según el tipo de hallazgo

- **App original** (UI, pantallas, flujos, librerías `.so`/`.framework`, shaders, strings): `docs/reverse/app/`
- **Formato `.osv`** (cajas ISOBMFF/MP4, tracks de video/audio/datos, átomos propietarios, thumbnails/LRV): `docs/reverse/format-osv/`
- **Stitching, calibración y estabilización** (fisheye, LUTs, proyección equirectangular, IMU/gyro, horizon leveling): `docs/reverse/stitching-projection/`
- **Pipeline de exportación** (códecs, perfiles, metadata espacial 360): `docs/reverse/export-pipeline/`

## Formato estándar de cada hallazgo

Incluye siempre:
1. **Estado**: `[VERIFICADO]` | `[HIPÓTESIS]` | `[DESCARTADO]`
2. **Fuente / Evidencia**: ID de muestra (p. ej. `OSV-001` en `samples/README.md`), binario analizado, comando ejecutado (`ffprobe`, script de `research/scripts/`, etc.) y salida relevante.
3. **Detalle técnico**: offsets, FourCCs, endianness, tipos de datos, unidades (rad/s, m/s², ms, ticks) o flujo observado.
4. **Impacto en la nueva app**: qué implica para el demuxer, stitcher, editor o exportador en `app/`.

## Promoción a `docs/spec/`
Cuando un comportamiento o estructura de bytes quede confirmado en al menos 2 muestras o validado mediante un PoC funcional en `research/scripts/`:
- Actualiza el documento correspondiente en `docs/spec/` (`osv-container-spec.md`, `calibration-imu-spec.md` o `app-requirements.md`).
- Añade términos nuevos a `docs/context/GLOSSARY.md` si ayudan a evitar ambigüedades entre chats.
