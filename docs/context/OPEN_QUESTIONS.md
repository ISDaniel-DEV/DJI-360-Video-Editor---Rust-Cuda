# Incógnitas Abiertas (`OPEN_QUESTIONS`)

Lista viva de preguntas por responder mediante análisis de muestras, ingeniería inversa de la app original o decisiones de producto.

## Formato `.osv` y Contenedor
- [ ] **OQ-001**: ¿Qué estructura exacta de pistas tiene un `.osv` (dos streams de video independientes dual-fisheye en un mismo MP4/ISOBMFF, o un stream side-by-side / top-bottom, más pista LRV/proxy)?
- [ ] **OQ-002**: ¿Qué códecs y perfiles de color usa (H.264 / H.265 / 10-bit D-Log M / HLG)?
- [ ] **OQ-003**: ¿Dónde se almacenan la calibración de lentes, datos de giroscopio/acelerómetro (IMU), timestamps y metadatos propietarios (átomos `moov/udta`, `meta`, pista `tmcd`/`meta`/`gpmd`/propietaria de DJI)?

## Stitching, Calibración y Estabilización
- [ ] **OQ-004**: ¿La calibración de lente viene embebida en cada `.osv` (polinomio/FOV/offset/rotación por cámara) o la app original usa tablas fijas por modelo/número de serie?
- [ ] **OQ-005**: ¿Cómo se sincronizan exactamente los timestamps de frames de video con las muestras IMU (offset, rolling shutter, frecuencia de muestreo)?
- [ ] **OQ-006**: ¿Qué algoritmo/modelo de proyección y blending de costura (feathering / optical flow / dynamic stitching) usa la app original?

## App Original y Pipeline de Exportación
- [ ] **OQ-007**: ¿Qué app original se toma como referencia principal (DJI Studio desktop, DJI Mimo móvil, versión concreta y plataforma)?
- [ ] **OQ-008**: ¿Qué plataforma objetivo y stack tecnológico queremos para la nueva app (`app/`) (p. ej. Desktop con Rust/Tauri/WebGPU, C++/Qt/Vulkan, Electron/WebCodecs/WebGL, Python+FFmpeg, etc.)?
- [ ] **OQ-009**: ¿Qué formatos de exportación necesita soportar el MVP (equirectangular 360 con metadata `sv3d`/`st3d`, reframe plano 16:9 / 9:16, ProRes/H.265)?
