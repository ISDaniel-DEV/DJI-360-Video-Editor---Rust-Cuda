# Arquitectura de la Nueva Aplicación (`app/`)

> **Estado**. El primer visor usa Rust y egui/eframe (`ADR-006`). La arquitectura objetivo ofrece CUDA y modo portátil (`ADR-005`). [Estado del visor](../../app/README.md)

El reproductor valida que las dos pistas HEVC compartan cadencia y edición temporal. Un proceso FFmpeg entrega cada pareja en una sola imagen horizontal y Rust la consume desde una cola acotada. Un segundo proceso envía PCM a CPAL. Las muestras enviadas al dispositivo, ajustadas por su latencia, marcan la posición de vídeo mientras hay audio. La búsqueda reinicia ambos procesos y conserva la orientación de la cámara. [ADR-007](../context/DECISIONS.md#adr-007--sincronización-de-reproducción-con-el-dispositivo-de-audio)

## Principio clave: Backend de cómputo desacoplado (`ComputeBackend`)
Para soportar tanto **CUDA completo** (estilo `Kemerd/OpenOSV`) como **modo No-CUDA** sin duplicar lógica de negocio:
- Un *trait* de renderizado/procesamiento abstrae subida de frames, muestreo de texturas/buffers dual-fisheye, aplicación de calibración + cuaternión IMU, proyección equirectangular/perspectiva y descarga/codificación de salida.
- El usuario podrá elegir el backend (`Auto`, `CUDA`, `wgpu / Portable GPU`, `CPU`) desde preferencias/CLI.

## Módulos lógicos previstos (Workspace / Crates Rust)

1. **`osv-demux` (Rust puro / FFI FFmpeg)**: Lectura del contenedor `.osv` (cajas ISOBMFF/MP4, streams `hvc1`, audio `mp4a`, pistas `djmd`/`dbgi`, `udta` y `camd`).
2. **`osv-imu` (Rust puro)**: Decodificador Protobuf (`dvtm_oq101.proto`), parser de calibración de lentes e integrador/filtro de cuaterniones IMU para estabilización y nivelación de horizonte.
3. **`osv-render-core`**: Modelo matemático unificado (lente fisheye -> esfera 3D -> equirectangular / cámara perspectiva reframe) compartido como fuente de verdad.
4. **`osv-backend-cuda`**: Implementación CUDA (NVDEC + kernels CUDA de stitching/EIS/color + NVENC).
5. **`osv-backend-wgpu` (No-CUDA)**: Implementación portátil en `wgpu` (WGSL compute/fragment shaders sobre DX12/Vulkan/Metal) + fallback CPU si es necesario.
6. **`osv-timeline`**: Modelo de proyecto, cortes (trim), keyframes de cámara (yaw/pitch/roll/FOV) e interpolación.
7. **`osv-exporter`**: Pipeline de exportación offline (360° con `sv3d`/`st3d` o plano reencuadrado).
8. **`osv-app` (UI)**: Reproductor interactivo 360°, selector de backend CUDA/No-CUDA, controles de reframe, timeline y cola de exportación.
