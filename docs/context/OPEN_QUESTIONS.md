# Incógnitas Abiertas (`OPEN_QUESTIONS`)

Lista viva de preguntas por responder mediante análisis de muestras, ingeniería inversa de la app original o decisiones de producto.

## Formato `.osv` y Contenedor
- [x] **OQ-001**: ¿Qué estructura exacta de pistas tiene un `.osv`? -> **[VERIFICADO en `OSV-001`]**: 2 pistas de video `hvc1` independientes (una por lente), 1 pista de audio `mp4a`, 2 pistas `meta` (`CAM meta` / `djmd`), 2 pistas `meta` (`CAM dbgi` / `dbgi`), más `moov/udta` y caja final de nivel superior `camd`. Ver [docs/reverse/format-osv/README.md](../reverse/format-osv/README.md).
- [x] **OQ-002**: ¿Qué códecs y perfiles de color usa? -> **[VERIFICADO en `OSV-001`]**: 2 pistas `hvc1` HEVC **Main 10 (`profile=2`, 10-bit YUV420)** `3840x3840` @ `29.97` fps, `colr=nclx` BT.709; `.LRF` usa 1 pista `avc1` H.264. *(Pendiente verificar modos D-Log M / HLG en otras muestras cuando `color_mode` no sea default).*
- [x] **OQ-003**: ¿Dónde se almacenan la calibración de lentes, datos IMU, timestamps y metadatos propietarios? -> **[VERIFICADO en `OSV-001`]**: en las pistas `djmd` (`CAM meta`, Protobuf `dvtm_oq101.proto` / `dvtm_library.proto`), pistas `dbgi` (`dbginfo_oq101.proto`), `udta/meta/ilst` (miniaturas JPEG `covr`/`snal`/`tnal`), `udta/Xtra` y la caja MP4 embebida `camd`.

## Stitching, Calibración y Estabilización
- [x] **OQ-004**: ¿La calibración de lente viene embebida en cada `.osv`? -> **[VERIFICADO en `OSV-001`]**: sí, viene embebida en `stream_meta.pano_dewarp_params` dentro de `djmd` Track #1 (`Sample 0`), con parámetros intrínsecos, distorsión (`k1..k5`, `tangent_coeff`), extrínsecos (`cam_extri_q`, `yaw/pitch/roll`) y polígono de oclusión para `master` y `slave`.
- [ ] **OQ-005**: ¿Cómo se sincronizan exactamente los timestamps de frames de video con las muestras IMU (offset, rolling shutter `24.02 ms`, `ITD_value`, `LRO_value`, `vsync` y `IMU_attitude_after_fusion`)?
- [ ] **OQ-006**. ¿Cómo aplica DJI los coeficientes tangenciales y `occlusion_pt` al construir la malla de `lens_model = 8.0`? El [PoC de `OSV-001`](../reverse/stitching-projection/model-8-and-seam.md) ya genera panorámicas con KB5 y cuaternión directo. Gyroflow lee `p` (campo 20), igual a `tangent_coeff` (campo 27) en los perfiles probados. Quedan la ecuación tangencial exacta de DJI y la comparación píxel a píxel.
- [ ] **OQ-010**. ¿Qué valores de `stitch_width`, `low_max_width`, `band_step` y `high_enhance_ratio` suministra DJI Studio para `OSV-001`? [Mezcla por bandas observada en APP-001](../reverse/stitching-projection/model-8-and-seam.md#verificado-mezcla-por-bandas-en-los-shaders-de-app-001).

## App Original y Pipeline de Exportación
- [x] **OQ-007**: ¿Qué app original se toma como referencia principal? -> **DJI Studio Windows `1.0.0.25947`** instalada en `E:\DJI Studio\1.0.0.25947\` (`APP-001`). Ver [docs/reverse/app/README.md](../reverse/app/README.md).
- [x] **OQ-008**. El primer visor usa Rust y egui/eframe en Windows. La arquitectura para la aceleración sigue definida por `ADR-005`, con CUDA y modo portátil. [Decisiones](DECISIONS.md)
- [ ] **OQ-009**: ¿Qué formatos de exportación necesita soportar el MVP? -> Parcialmente implementado en [export.rs](../../app/src/export.rs): reencuadre plano (`16:9`, `9:16`, `1:1`, `4:3`, `21:9`) y equirectangular 360° con `st3d`/`sv3d`, en `H.264`/`HEVC` (CPU o `NVENC`). [Implementados HEVC Main 10 y LUT 3D](../reverse/export-pipeline/postprocessing-and-color-science-research.md). NVENC Main 10 verificado en RTX A1000 con FFmpeg 7.1. Queda ProRes si se requiere.
- [ ] **OQ-011**. ¿Identifica el valor 19 de ColorMode el perfil D-Log M en los archivos de esta cámara? 0043 tiene valor 0. [Detección provisional](../reverse/export-pipeline/postprocessing-and-color-science-research.md) probada con paquetes sintéticos. Falta una captura D-Log M conocida para confirmar el valor y validar el resultado frente a DJI Studio.
