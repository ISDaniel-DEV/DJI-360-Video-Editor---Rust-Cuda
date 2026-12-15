# Registro de Decisiones (`DECISIONS`)

Decisiones técnicas, de alcance y arquitectura (formato ADR ligero). Cualquier chat futuro debe respetar estas decisiones salvo que se revisen explícitamente con el usuario.

---

## ADR-001: Separación estricta entre investigación (`docs/reverse/`), especificación (`docs/spec/`) e implementación (`app/`)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: En ingeniería inversa abundan las hipótesis temporales y pruebas descartadas que no deben mezclarse con la verdad verificada ni con el código final de producción.
- **Decisión**:
  - `docs/reverse/` guarda notas exploratorias, hipótesis y volcados por subsistema.
  - `docs/spec/` contiene únicamente formatos, esquemas y requisitos validados.
  - `research/` aloja PoCs desechables; `tools/` utilidades reutilizables; `app/` el editor final.
- **Consecuencias**: Cualquier nuevo chat sabe exactamente dónde leer la especificación fiable (`docs/spec/`) sin tener que reinterpretar notas experimentales antiguas.

## ADR-002: Exclusión de muestras multimedia y binarios del historial de Git
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: Los archivos `.osv`, exportaciones 360° y paquetes de app (APK/IPA/ejecutables) pesan cientos de MB o varios GB.
- **Decisión**: Ignorar todo binario multimedia y ejecutable en `.gitignore` y mantener únicamente un catálogo descriptivo en `samples/README.md`.
- **Consecuencias**: El repositorio es ligero, versionable y portable entre máquinas y chats, aunque los archivos de `samples/` deben mantenerse localmente fuera de Git.

## ADR-003: Uso de `morluto/rea` en `external/rea/` como toolkit de ingeniería inversa (ignorado en Git)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: Para analizar la app original de DJI (binarios nativos, APK/desktop/Electron, shaders y SDKs) se requiere un toolkit estructurado de ingeniería inversa.
- **Decisión**: Clonar `https://github.com/morluto/rea.git` en `external/rea/` e ignorar `external/*` (excepto `external/README.md`) en `.gitignore` para evitar submódulos o repositorios anidados sucios en el historial de `ReverseDJI`.
- **Consecuencias**: Cualquier sesión dispone localmente de `external/rea/` sin sobrecargar el repositorio principal.

## ADR-004: Lenguaje principal de la nueva app editora: Rust (`app/`)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: El editor 360° requiere alto rendimiento en demuxing, integración IMU, renderizado GPU en tiempo real y exportación offline.
- **Decisión**: Construir la nueva aplicación en `app/` usando **Rust**.
- **Consecuencias**: Se priorizan crates de Rust para el pipeline nativo (FFmpeg/FFI o demuxer MP4 propio, UI/render GPU y bindings CUDA), manteniendo modularidad estricta entre backend de cómputo y frontend UI.

## ADR-005: Backend de aceleración seleccionable (CUDA + alternativa no-CUDA)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: El usuario quiere aprovechar aceleración completa por **CUDA** (tomando como referencia el enfoque de `https://github.com/Kemerd/OpenOSV`, pensado como plugin para otros editores), pero también poder elegir un modo **no-CUDA** (portátil en hardware sin NVIDIA).
- **Decisión**: Diseñar la arquitectura de `app/` con un *trait* / interfaz común de pipeline GPU/cómputo que permita elegir en tiempo de ejecución o configuración entre:
  1. **Backend CUDA**: decodificación hardware + kernels CUDA de proyección/stitching/stabilización/color + codificación NVENC/FFmpeg.
  2. **Backend No-CUDA**: renderizado portátil (`wgpu` / Vulkan / DX12 / OpenGL compute-fragment shaders + CPU/FFmpeg fallback).
- **Consecuencias**: Las fórmulas de calibración, proyección fisheye -> equirectangular/reframe y matemáticas IMU deben definirse de forma agnóstica en `docs/spec/` para garantizar paridad visual entre ambos backends.

## ADR-006 — Interfaz egui/eframe para el primer visor

- **Fecha**. 2026-12-11.
- **Decisión**. Usar egui/eframe para la ventana, los controles de cámara y la presentación de una textura generada por el visor. El primer ejecutable lee la calibración en Rust, decodifica con un proceso local FFmpeg y aplica en CPU la proyección radial del PoC.
- **Consecuencias**. El visor permite comprobar la geometría sobre un fotograma real en Windows. El estado de la cámara y la proyección viven fuera del código de la ventana. Los backends previstos en ADR-005 podrán conservar esa separación.

## ADR-007 — Sincronización de reproducción con el dispositivo de audio

- **Fecha**. 2026-12-11.
- **Decisión**. Obtener PCM con FFmpeg y enviarlo al dispositivo predeterminado mediante CPAL. Durante la reproducción con sonido, el visor selecciona el par de fotogramas a partir de las muestras enviadas al dispositivo y su latencia estimada.
- **Consecuencias**. El audio tiene un margen de avance acotado si la decodificación de vídeo se retrasa. Pausar retiene la posición del PCM y buscar vuelve a abrir ambas decodificaciones desde el nuevo instante. Si no hay audio o la salida falla, el vídeo usa su reloj local.

## ADR-008 — Backends GPU duales (`CUDA` vía `nvcuda.dll` PTX + `wgpu` Vulkan) y exportación 360° espacial
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: Cumplir `ADR-005` sin exigir CUDA Toolkit (`nvcc`) en compilación ni romper la portabilidad en equipos sin GPU NVIDIA, manteniendo paridad exacta con el modelo CPU.
- **Decisión**:
  - `app/src/backend.rs` abstrae el renderizado en `BackendEngine` con selector en tiempo real (`Auto`, `CUDA`, `wgpu`, `CPU`).
  - `backend/cuda.rs` carga `nvcuda.dll` (`libloading`) dinámicamente y ejecuta un kernel PTX (`osv_project`) directamente en la GPU NVIDIA con caché de frame en VRAM (`frame_token`).
  - `backend/wgpu_gpu.rs` ejecuta el mismo pipeline mediante compute shader WGSL (`wgpu` sobre Vulkan en Windows/Linux, Metal en macOS).
  - `export.rs` reutiliza `BackendEngine`, añade selección de códec (`Auto`, `H.264/HEVC CPU`, `H.264/HEVC NVENC`) y soporta exportación equirectangular 360° inyectando átomos ISOBMFF `st3d` + `sv3d` (`svhd`/`proj`/`equi`) con reajuste de `stco`/`co64`.
- **Consecuencias**: Compilación 100% autocontenida en Rust; aceleración GPU real tanto en el visor como en exportación.

## ADR-009 — Pipeline `NV12` directo a GPU con pool reciclable de buffers y pipe de 4 MB
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: En calidad `Original (nativo)` (`7680×3840`), FFmpeg tardaba `~244 ms/frame` (`4.1 fps`) por `format=rgb24` en CPU + transferencia de `88.5 MB` por un pipe de Windows de `4 KB`, y `BackendEngine::render_rgba` empleaba `28.15 ms` extra en `rgb_to_packed_u32` (CPU) más `118 MB` paginables por PCIe (`~39–56 ms`).
- **Decisión**:
  - Introducir `VideoFrame` (`Nv12` / `Rgb24`) en [osv.rs](../../app/src/osv.rs) para mantener `Decoder` en formato nativo `NV12` (mitad de ancho de banda y conversión `p010le → nv12` en `scale_cuda`), junto a un pool circular de buffers (`Nv12Buffer::drop`) y pipe de salida de `4 MB` en Windows (`large_stdout_pipe`).
  - Muestrear `NV12` directamente (`Y` + `UV` bilineales con matriz `tv, bt709`) dentro de CPU ([osv.rs](../../app/src/osv.rs)), WGSL ([wgpu_gpu.rs](../../app/src/backend/wgpu_gpu.rs)) y PTX CUDA ([cuda.rs](../../app/src/backend/cuda.rs)) usando memoria *pinned* (`cuMemAllocHost_v2`).
- **Consecuencias**: Elimina `rgb_to_packed_u32` (`0.00 ms`), multiplica por ~10× la velocidad de decodificación `Original` (`22.80 ms/frame`, `43.9 fps`) y reduce el renderizado `CUDA` de un nuevo fotograma `Original` de `39.45 ms` a **`6.22 ms`** (`1280×720`) / **`7.28 ms`** (`1920×1080`).

## ADR-010 — Precisión del color al exportar la línea de tiempo
- **Fecha** 2026-12-15. Decisión implementada en [export.rs](../../app/src/export.rs).
- La vista previa mantiene NV12 y RGBA8. La exportación decodifica P010, proyecta RGB10 empaquetado y procesa RGB48 con operaciones en f32. De este modo se evita cuantificar a RGB24 antes de codificar HEVC Main 10.
- Los ajustes de color se comparten en CPU con Rayon. El coste aumenta en memoria y transferencia. Se mantiene la entrega de 8 bits por defecto y el cambio a HEVC es explícito al seleccionar 10 bits. Ver [pruebas y límites](../reverse/export-pipeline/postprocessing-and-color-science-research.md).

## ADR-011 — Ajustes de imagen compartidos con WGSL y selección de codificador
- **2026-12-15**. [grading.rs](../../app/src/backend/grading.rs) y [grading.wgsl](../../app/src/backend/grading.wgsl) comparten el cálculo de color en las dos opciones GPU. Se mantiene la proyección CUDA cuando se elige CUDA. Se usa Rayon para CPU, fotogramas pequeños o cuando la GPU no admite el trabajo. La memoria intermedia del host sigue siendo necesaria.
- El FFmpeg principal sigue decodificando. Para NVENC se prueba el códec y el perfil real con una entrada válida de 320×180. Si falla se permite un segundo ejecutable local. El modo automático conserva la alternativa CPU.
- No se almacenan binarios ni LUT de DJI en Git. La selección provisional de perfil se aplica solo al crear clips y queda editable en el proyecto.
