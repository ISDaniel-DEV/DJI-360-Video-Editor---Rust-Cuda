# DJI 360 Video Editor — Rust + CUDA (`ReverseDJI`)

> [!WARNING]
> **Estado del proyecto: Early Access (en desarrollo activo)**
>
> Este editor se encuentra actualmente en una fase temprana (*Early Access*). Aunque ya es funcional para abrir, previsualizar, estabilizar, editar en línea de tiempo multipista y exportar archivos `.osv` 360° acelerados por GPU, **todavía contiene bastantes bugs, casos límite sin pulir y funciones pendientes** que se irán corrigiendo y completando progresivamente en próximas versiones.

Editor de vídeo 360° nativo escrito desde cero en **Rust**, orientado a los archivos propietarios **`.osv`** de cámaras DJI Osmo 360, con renderizado seleccionable en **CUDA (PTX vía `nvcuda.dll`)**, **`wgpu` (Vulkan)** o **CPU (`Rayon`)**.

El proyecto nació mediante ingeniería inversa limpia del contenedor `.osv`, los esquemas de telemetría/calibración y el pipeline de referencia de **DJI Studio (`1.0.0.25947`)**, con el objetivo de ofrecer una alternativa ligera, rápida, abierta y extensible sin depender de capas pesadas de Qt/OpenCV/runtimes propietarios cerrados.

---

## Qué incluye actualmente

- **Lectura nativa de `.osv`**:
  - Demuxing ISOBMFF/MP4 propio para las dos pistas HEVC Main 10 de 10 bits (`3840×3840` o `3000×3000` en 6K con recorte de sensor), audio `mp4a`, portadas JPEG embebidas (`covr`), calibración óptica de ambas lentes y telemetría IMU a `1000 Hz`.
- **Pipeline GPU `NV12` directo (`CUDA` / `wgpu` / `CPU`)**:
  - Decodificación acelerada por hardware (`scale_cuda` / NVDEC cuando está disponible) entregando planos `NV12` directamente a memoria *pinned* de CUDA o buffers `wgpu`, evitando la conversión `rgb24` en CPU.
  - Muestreo dual-fisheye, corrección de distorsión tangencial (`p1, p2`), mezcla de costura en 2 bandas de frecuencia con compensación RGB ecuatorial y máscara de oclusión opcional.
- **Estabilización IMU y cámara virtual 360°**:
  - Estabilización por defecto en **Dirección fija**, cambiable a `Off`, `Suave` u `Horizonte`.
  - Modo **Reencuadre** (`16:9`, `9:16`, `1:1`, `4:3`, `21:9`), **Esfera**, presets rápidos (`Rectilínea`, `Ancha`, `Ultrapanorámica`, `Bola de cristal`, `Asteroide`), seguimiento de sujeto y fotogramas clave interpolados.
- **Línea de tiempo multipista (`V1`, `V2`, `+ Pista`)**:
  - Arrastrar y soltar clips, recorte (`In`/`Out`), corte con `B`/`S`, recorte rápido previo/posterior con `Q`/`W`, `Ctrl+Z` / `Ctrl+Y`, zoom profundo hasta `0.25 s` visibles (`Ctrl+Rueda` / barra horizontal) y paneles redimensionables con persistencia automática.
  - **Superposición visual entre pistas**: controla **Opacidad**, **Escala (PiP)** y **Posición X/Y** para ver y renderizar el vídeo de las pistas inferiores avanzando por detrás tanto en vivo como al exportar.
  - **Audio**: forma de onda en streaming con umbrales en color, control de ganancia en `dB` (estilo barra CapCut + pestaña `Audio`), limitador de pico máximo (`alimiter`) y reverb estéreo algorítmico (`aecho`).
- **Proyectos `.rdji` y exportación MP4**:
  - Guardado atómico en `.rdji`, autoguardado tras cada cambio, recuperación automática tras cierre sin guardar y exportación MP4 (`H.264`/`HEVC` por CPU o `NVENC`) con soporte espacial 360° (`st3d` / `sv3d`).

---

## Comparativa y Benchmarks: DJI Studio vs Este Editor (Rust + CUDA)

### 1. Comparativa de arquitectura y pipeline

> [!NOTE]
> **Nota de transparencia sobre DJI Studio**: **DJI Studio (`1.0.0.25947`)** es una aplicación GUI cerrada sin interfaz CLI ni contadores públicos de milisegundos/FPS por etapa, por lo que **no incluimos cifras de FPS inventadas** para la app oficial. La tabla inferior compara su arquitectura verificada (extraída de sus binarios y 254 shaders GLSL documentados en [`docs/reverse/app/README.md`](docs/reverse/app/README.md)) frente a nuestra implementación actual en Rust.

| Aspecto | DJI Studio oficial (`1.0.0.25947`) | DJI 360 Video Editor — Rust + CUDA |
|---|---|---|
| **Runtime e interfaz** | Qt 6 + QML cifrado + `mltframework-win.dll` (`~47.5 MB` exe + cientos de MB en DLLs) | Binario nativo en Rust + `eframe`/`egui` (`~14.6 MB` exe + `ffmpeg.exe`) |
| **Proyección y stitching** | Mallas deformadas en CPU (`dual_fisheye_video_eis_win.dll`) + **254 shaders OpenGL GLSL** (`stitch_with_sym.dll`, `mtmd_panorama.dll`) + OpenCV | **Kernels CUDA PTX nativos** directos sobre `NV12` (`nvcuda.dll`), **`wgpu` (Vulkan)** o **CPU (`Rayon`)** seleccionables en caliente |
| **Transferencia a GPU** | Pipeline clásico Qt/OpenGL/FFmpeg con texturas y buffers de costura | `scale_cuda` → `NV12` directo a memoria *pinned* CUDA (`0.00 ms` de conversión RGB en CPU) |
| **Calidad de costura** | **Más madura**: flujo óptico (`DisFlowOpt`), fusión multibanda completa y compensación `YCrCb` | **Early Access**: mezcla de 2 bandas, ganancia RGB ecuatorial, tangencial `p1/p2` y oclusión suave (*flujo óptico y D-Log M pendientes*) |
| **Licencia y extensibilidad** | Software propietario cerrado | Código abierto en Rust, transparente e inspeccionable |

### 2. Benchmarks reales medidos (`OSV-001` en `NVIDIA RTX A1000 6GB Laptop GPU`)

Pruebas ejecutadas directamente sobre el código actual usando la muestra real `OSV-001` (`CAM_20260725182409_0033_D.OSV`, `3840×3840` dual-fisheye HEVC 10-bit) en modo `--release`.

#### Comparativa de proyección entre backends (`CPU` vs `wgpu` vs `CUDA`)
Entrada en vista previa **Alta (`1728×864`)**:

| Resolución de salida | Backend | Giro de cámara (frame en caché) | Nuevo fotograma (subida + proyección) | Aceleración vs CPU |
|---|---|---:|---:|---:|
| **`1280×720`** | CPU (`Rayon`) | `22.51 ms` (`44.4 fps`) | `19.16 ms` (`52.2 fps`) | `1.0×` |
| **`1280×720`** | `wgpu` (Vulkan) | `4.18 ms` (`239.1 fps`) | `3.35 ms` (`298.4 fps`) | `5.4× – 5.7×` |
| **`1280×720`** | **`CUDA` (PTX)** | **`1.27 ms` (`790.5 fps`)** | **`1.36 ms` (`732.7 fps`)** | **`14.1× – 17.7×`** |
| **`2560×1280`** | CPU (`Rayon`) | `62.04 ms` (`16.1 fps`) | `52.89 ms` (`18.9 fps`) | `1.0×` |
| **`2560×1280`** | `wgpu` (Vulkan) | `5.43 ms` (`184.3 fps`) | `5.65 ms` (`176.9 fps`) | `9.4× – 11.4×` |
| **`2560×1280`** | **`CUDA` (PTX)** | **`2.54 ms` (`394.3 fps`)** | **`2.57 ms` (`389.7 fps`)** | **`20.6× – 24.4×`** |

#### Perfilado etapa a etapa en Calidad **`Original` 8K (`7680×3840` → visor)**

| Etapa del pipeline | Tiempo medido | Notas |
|---|---:|---|
| `FFmpeg decode + pipe` (`scale_cuda` → `NV12`) | `39.62 ms/frame` (`25.2 fps`) | Medición en arranque de `20` frames en `OSV-001` (el mayor cuello de botella en 8K nativo; en flujo continuo 60fps sobre clips largos se han registrado `~37–58 fps`) |
| `compute_seam_gain` (CPU) | `0.03 ms` | Compensación de exposición/color en costura |
| `rgb_to_packed_u32` (CPU) | `0.00 ms` | Eliminado por completo usando muestreo `NV12` nativo en GPU |
| **`CUDA` render (mismo frame en VRAM)** | **`0.92 ms`** | Recálculo instantáneo al rotar cámara o ajustar parámetros |
| **`CUDA` render (`1280×720`, frame nuevo)** | **`6.65 ms`** | Incluye subida *pinned* `NV12` + kernel (`5.70 ms` de diferencia) |
| **`CUDA` render (`1920×1080`, frame nuevo)** | **`8.85 ms`** | ~`113 fps` solo en proyección 8K → 1080p |
| `wgpu` render (`1280×720`, frame nuevo) | `10.96 ms` | Alternativa portátil Vulkan sin CUDA |

Puedes ejecutar exactamente estos benchmarks en tu máquina desde el menú de la propia app (**Inspector → Clip → Comparar CPU vs wgpu vs CUDA**) o por CLI:

```powershell
$env:REVERSE_DJI_TEST_OSV = "RUTA\A\TU_ARCHIVO.OSV"
cargo test --release --offline --manifest-path app\Cargo.toml -- --ignored --nocapture benchmark_backends_on_osv profile_original_pipeline
```

---

## Estado Early Access y errores/limitaciones conocidas

Ten en cuenta antes de usarlo en producción que todavía faltan ajustes y hay fallos abiertos en seguimiento ([`docs/context/OPEN_QUESTIONS.md`](docs/context/OPEN_QUESTIONS.md)):

- **Costura y color**: falta portar el flujo óptico (`DisFlowOpt`), la compensación radiométrica `YCrCb` completa y los perfiles/LUTs **D-Log M / HLG** (pueden notarse ligeras uniones en escenas con mucho paralaje cercano).
- **Estabilización avanzada**: falta validar el ajuste fino de *rolling shutter* (`sensor_readout_time`) y posibles derivas puntuales al cambiar de clip en pistas superpuestas.
- **Audio multipista en superposición**: la mezcla visual de capas ya superpone `V1` detrás de `V2`, pero en reproducción en vivo el audio reproduce principalmente la pista superior activa.
- **Compatibilidad NVENC**: el `ffmpeg.exe` empleado en pruebas locales requiere driver NVIDIA `>= 610.00` (NVENC API `13.1`) para `h264_nvenc`; en drivers anteriores (como `596.71`), el modo `Auto` cambia automáticamente a `libx264` manteniendo la proyección en CUDA.
- **Estabilidad UI / UX**: todavía pueden aparecer bugs puntuales al arrastrar rápidamente múltiples clips, cambiar calidades de vista previa en vivo o manejar archivos dañados.

---

## Cómo compilar y generar la carpeta portable del `.exe` (Windows)

El binario compilado (`reversedji.exe`, ~`14.6 MB`) enlaza únicamente contra librerías estándar de Windows (y carga `nvcuda.dll` o Vulkan dinámicamente si tu GPU los soporta). Para funcionar de forma totalmente portable sin instalar nada más, **solo necesita dos archivos en la misma carpeta**: `reversedji.exe` y `ffmpeg.exe` (con soporte HEVC; `ffmpeg.exe` no se sube a GitHub porque pesa ~`100 MB` y `.gitignore` bloquea los `.exe`).

### 1. Requisitos previos
- **Rust** (`cargo` + toolchain `x86_64-pc-windows-msvc` o `x86_64-pc-windows-gnullvm`).
- **`ffmpeg.exe`** para Windows (por ejemplo, una build *essentials*/*full* reciente con `HEVC` / `libx264` / `AAC`).

### 2. Compilar el ejecutable `--release`

Desde la raíz del repositorio:

```powershell
cargo build --release --locked --manifest-path app/Cargo.toml
```

Esto generará el binario optimizado en:
`app\target\release\reversedji.exe`

*(Nota sobre el workspace de desarrollo local: si usas la toolchain portátil aislada en `research\dumps\rust-toolchain` o un directorio `--target-dir` alternativo como `app\target\autosave` cuando el `.exe` anterior esté abierto, el ejecutable aparecerá en `app\target\<target-dir>\release\reversedji.exe`.)*

### 3. Crear la carpeta final lista para usar / distribuir

Crea una carpeta nueva (por ejemplo `DJI-360-Editor`) y copia dentro **únicamente** `reversedji.exe` y `ffmpeg.exe`:

```powershell
New-Item -ItemType Directory -Force "dist\DJI-360-Editor" | Out-Null
Copy-Item "app\target\release\reversedji.exe" "dist\DJI-360-Editor\reversedji.exe"
Copy-Item "RUTA\A\TU\ffmpeg.exe" "dist\DJI-360-Editor\ffmpeg.exe"
```

Con eso ya tienes la carpeta portable completa:

```text
DJI-360-Editor/
├── reversedji.exe
└── ffmpeg.exe
```

Orden en que `reversedji.exe` busca FFmpeg al arrancar (`find_ffmpeg` en [`app/src/osv.rs`](app/src/osv.rs)):
1. Variable de entorno `REVERSE_DJI_FFMPEG` (si está definida).
2. `ffmpeg.exe` junto a `reversedji.exe` en esa misma carpeta (**recomendado para modo portable**).
3. `ffmpeg.exe` disponible en el `PATH` del sistema.

### 4. Ejecutar directamente

Haz doble clic sobre `reversedji.exe` (o ábrelo desde consola pasando un `.OSV` o `.rdji`):

```powershell
.\dist\DJI-360-Editor\reversedji.exe
.\dist\DJI-360-Editor\reversedji.exe "D:\DCIM\CAM_001\archivo.OSV"
```

Consulta más detalles de controles y atajos en [`app/README.md`](app/README.md).

---

## Estructura del repositorio

```text
.
├── app/                        # Código fuente Rust del editor 360° (CUDA, wgpu, CPU, timeline, export)
├── docs/
│   ├── context/                # Estado vivo del proyecto, decisiones de arquitectura (ADR) y dudas abiertas
│   ├── reverse/                # Análisis e ingeniería inversa de DJI Studio, formato .osv y stitching
│   ├── spec/                   # Especificaciones verificadas (.osv, calibración e IMU)
│   └── architecture/           # Diseño técnico por módulos
├── research/                   # Scripts exploratorios de inspección (sin binarios pesados en Git)
├── tools/                      # Utilidades auxiliares
├── samples/                    # Catálogo de muestras locales (los archivos binarios están ignorados en Git)
└── external/                   # Referencias externas (ignoradas en Git)
```

---

## Autor y contacto

**Desarrollado por Isaac Serban** · Fundador de **[SerbanTech](https://serbantech.es/)** *(Serban Tech)* — diseño web y desarrollo de software a medida en Sagunto, Valencia (España) y en remoto.

- **Web:** [https://serbantech.es/](https://serbantech.es/)
- **Sobre SerbanTech:** [https://serbantech.es/sobre-serbantech/](https://serbantech.es/sobre-serbantech/)
- **LinkedIn:** [https://www.linkedin.com/in/isaac-serban/](https://www.linkedin.com/in/isaac-serban/)
- **GitHub SerbanTech:** [https://github.com/serbantech](https://github.com/serbantech)
