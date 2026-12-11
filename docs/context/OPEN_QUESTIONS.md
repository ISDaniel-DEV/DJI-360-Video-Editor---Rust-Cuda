# Incógnitas Abiertas (`OPEN_QUESTIONS`)

Lista viva de preguntas por responder mediante análisis de muestras, ingeniería inversa de la app original o decisiones de producto.

## Formato `.osv` y Contenedor
- [x] **OQ-001**: ¿Qué estructura exacta de pistas tiene un `.osv`? -> **[VERIFICADO en `OSV-001`]**: 2 pistas de video `hvc1` independientes (una por lente), 1 pista de audio `mp4a`, 2 pistas `meta` (`CAM meta` / `djmd`), 2 pistas `meta` (`CAM dbgi` / `dbgi`), más `moov/udta` y caja final de nivel superior `camd`. Ver [docs/reverse/format-osv/README.md](../reverse/format-osv/README.md).
- [ ] **OQ-002**: ¿Qué códecs y perfiles de color usa (H.264 / H.265 / 10-bit D-Log M / HLG)? *(Confirmado `hvc1`/HEVC en `.OSV` y `avc1`/H.264 en `.LRF`; falta perfil/bit-depth/resolución).*
- [ ] **OQ-003**: ¿Dónde se almacenan la calibración de lentes, datos de giroscopio/acelerómetro (IMU), timestamps y metadatos propietarios? *(Localizados candidatos: tracks `djmd`/`dbgi`, `udta/meta/ilst`, `udta/Xtra` (`dvtm_oq101.proto`) y caja `camd` de 691 KB; falta decodificar cada uno).*

## Stitching, Calibración y Estabilización
- [ ] **OQ-004**: ¿La calibración de lente viene embebida en cada `.osv` (polinomio/FOV/offset/rotación por cámara) o la app original usa tablas fijas por modelo/número de serie?
- [ ] **OQ-005**: ¿Cómo se sincronizan exactamente los timestamps de frames de video con las muestras IMU (offset, rolling shutter, frecuencia de muestreo)?
- [ ] **OQ-006**: ¿Qué algoritmo/modelo de proyección y blending de costura (feathering / optical flow / dynamic stitching) usa la app original?

## App Original y Pipeline de Exportación
- [x] **OQ-007**: ¿Qué app original se toma como referencia principal? -> **DJI Studio Windows `1.0.0.25947`** instalada en `E:\DJI Studio\1.0.0.25947\` (`APP-001`). Ver [docs/reverse/app/README.md](../reverse/app/README.md).
- [ ] **OQ-008**: ¿Qué plataforma objetivo y stack tecnológico queremos para la nueva app (`app/`) (p. ej. Desktop con Rust/Tauri/WebGPU, C++/Qt/Vulkan, Electron/WebCodecs/WebGL, Python+FFmpeg, etc.)?
- [ ] **OQ-009**: ¿Qué formatos de exportación necesita soportar el MVP (equirectangular 360 con metadata `sv3d`/`st3d`, reframe plano 16:9 / 9:16, ProRes/H.265)?
