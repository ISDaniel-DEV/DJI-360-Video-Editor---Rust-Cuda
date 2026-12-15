# Investigación Profunda: Postprocesado de Vídeo, Ciencia del Color y Mejora de Calidad Visual

> **Fecha**: 2026-12-15
> **Objetivo**: Analizar los referentes mundiales en ciencia del color, mapeo tonal, enfoque, reducción de ruido y escalado GPU, comparándolos con el estado actual de **ReverseDJI** (`app/src/osv.rs`, `backend.rs`, `cuda.rs`, `export.rs`) para trazar una hoja de ruta de calidad profesional aplicada a archivos `.OSV` de DJI.

---

## Resultado de la integración del 15 de diciembre de 2026

**[VERIFICADO]** Se comprobó la muestra `CAM_20261208162750_0043_D.OSV` con `ffmpeg -hide_banner -i`. Las pistas 0 y 1 son HEVC Main 10, con 84 789 y 84 609 kb/s. La pista 2 es AAC estéreo a 48 kHz. El diagnóstico de la sección 1 corresponde a la versión anterior.

- **Imagen**. El visor usa NV12. La exportación de la línea de tiempo lee ambas lentes nativas en P010. CPU, CUDA PTX y wgpu usan Catmull-Rom en luminancia y ponderan las muestras UV según la luminancia local. La proyección entrega RGB10 empaquetado en 32 bits. Se expande a RGB48 antes de aplicar ajustes, máscaras y mezcla. La entrega a FFmpeg es `rgb48le`.
- **Color**. El cálculo por píxel usa f32 en WGSL o Rayon, con linealización sRGB, exposición en EV, pivote 0,18, adaptación en LMS, OKLab, compresión de altas luces y filtrado guiado. Esta curva es propia. La salida SDR lleva matriz y etiquetas BT.709. Los ajustes de color pueden cambiar el resultado de proyectos antiguos. Las LUT 3D usan interpolación tetraédrica. El proyecto guarda la ruta y la intensidad.
- **Salida**. El modo de 8 bits aplica ruido triangular antes de convertir. El de 10 bits usa HEVC con `yuv420p10le` para x265 o `p010le` para NVENC. Automático prueba el formato del codificador. La reducción de bandas es opcional.
- **Pruebas**. `gpu_backends_match_cpu_projection` compara la proyección sintética P010 con CPU en RTX A1000 (CUDA y wgpu DX12). `grading_preserves_sub_byte_steps` exige más de 900 niveles tras ajustar una rampa de 1024. Las pruebas de exportación usan el mismo archivo 0043 en dos pistas con salida 320×180 para H.264 y 1920×1080 para HEVC Main 10. FFmpeg decodificó audio y vídeo y se verificó el perfil Main 10 con claridad, textura, intensidad, reducción de ruido y de bandas. No es una medición de rendimiento a resolución 8K.
### Aceleración de color y validación NVENC del 15 de diciembre de 2026

**[VERIFICADO]** En la RTX A1000 6 GB con controlador 596.71, el FFmpeg principal requiere NVENC 13.1 y el equipo ofrece 13.0. El encoder auxiliar de `imageio-ffmpeg==0.6.0` para Windows x64 (FFmpeg 7.1, SHA-256 `2ce797a0f88d7f067180338fb227f7b1928ea727bd9a4d7a1d022f7c52af71a3`) permitió usar `hevc_nvenc` Main 10 y `h264_nvenc`. Probar HEVC con 128×128 devolvía dimensiones inferiores al mínimo. El sondeo se realiza con 320×180.

**[VERIFICADO]** Pruebas desde `app/` con `REVERSE_DJI_TEST_OSV` y `REVERSE_DJI_TEST_OSV_6K` apuntando a la misma grabación 0043, y `REVERSE_DJI_FFMPEG` y `REVERSE_DJI_NVENC_FFMPEG` a los dos ejecutables. Esta ejecución no valida otra grabación 6K.

- `cargo test --release --locked --offline -- --nocapture` pasó 55 pruebas. En `gpu_color_matches_cpu` la diferencia máxima entre CPU y WGSL en las cinco combinaciones fue de 11 unidades sobre 65535 en RGB48 y 3 sobre 255 en vista previa. Se incluyó la LUT local de DJI Studio.
- `cargo test --release --locked --offline -- --ignored grade_4k exports_ --nocapture --test-threads=1` pasó cuatro pruebas. El registro confirmó `hevc_nvenc` y `h264_nvenc` en la línea de tiempo y se decodificaron las salidas con FFmpeg. También se verificaron MP3 y WAV.
- En una pasada sintética de 3840×2160 tras calentar el shader, `grade_4k` midió 644,1 ms en CPU y 76,0 ms en GPU incluyendo transferencia y lectura, con diferencia máxima de 16 sobre 65535. Solo mide el ajuste de un fotograma. La proyección CUDA o wgpu entrega datos al host antes de la etapa WGSL. No se ha eliminado esa copia.

**[VERIFICADO]** La pista `djmd` de 0043 dio `ProductMeta.stream_meta.color_mode.color_mode = 0` (campos Protobuf 2 → 4 → 1). El descriptor de APP-001 llama al valor 19 `COLOR_MODE_CAM_MLG_M`. El archivo `filter/LUT/LOG_Osmo360_DLogM/filter.json` de DJI Studio 1.0.0.25947 indica `mika.lut2` con `DJI Osmo 360 D-Log M to Rec.709 V1.cube`, tamaño 33³, SHA-256 `b18162854ab47702068410c33afa98a8cb6eef159fc5a04ce0e65fad0fd8947e`. Su cabecera contiene una referencia a Mavic 3 Pro. La asociación con Osmo 360 se basa en el filtro instalado.

**[HIPÓTESIS]** Se interpreta el perfil 19 como posible D-Log M al crear clips. Se elige la LUT local si existe y en su ausencia la curva aproximada. Los perfiles ausentes, 0, 9 y 22 quedan intactos. Se comprobó la lógica con paquetes sintéticos. Falta validar la identificación con una captura D-Log M conocida, una carta de color y la salida de DJI Studio. La prueba numérica comprueba la interpolación de la tabla, no la fidelidad de la cámara.

## 1. Diagnóstico de la fuente real `.OSV` y el motor previo a la integración `[VERIFICADO]`

### 1.1 Qué entrega realmente la cámara DJI Osmo 360
Inspección directa con `ffmpeg.exe` sobre `CAM_20261208162750_0043_D.OSV`:
- **Pistas de vídeo**: `2× hevc (Main 10) (hvc1)`, **`yuv420p10le(tv, bt709)`**, `3840×3840`, `50 fps`, **`~84.7 Mbps` por lente (`~170 Mbps` combinados)**.
- **Implicación crítica**: el archivo original tiene **10 bits de profundidad (`1024` niveles por canal, 4× más precisión que 8 bits)** y **croma 4:2:0** (`1920×1920` UV vs `3840×3840` Y).

### 1.2 Limitaciones matemáticas y de precisión detectadas antes de la actualización
| Etapa | Estado actual en ReverseDJI | Impacto visual / cuello de botella | Referencia en código |
|---|---|---|---|
| **Decodificación** | `Decoder::start` fuerza `-pix_fmt nv12` (**8 bits**) y `scale_cuda` sin filtro de alta nitidez | Descarta 2 bits del HEVC `10-bit` original antes de gradar -> riesgo de *banding* en cielos al levantar sombras/contraste | [osv.rs](../../../app/src/osv.rs#L918-L985) |
| **Upsampling de croma (4:2:0 -> RGB)** | Interpolación **bilineal** en `U/V` tanto en CPU (`osv.rs`) como en PTX (`cuda.rs`) | Suaviza bordes de color finos (hojas, texto, bordes rojos/azules) frente a reconstrucción guiada por luma | [osv.rs](../../../app/src/osv.rs#L170-L202), [cuda.rs](../../../app/src/backend/cuda.rs#L259-L289) |
| **Remuestreo al proyectar / exportar** | Muestreo **bilineal** en proyección (`cuda.rs`/`projection.rs`) | Cuando el FOV es estrecho (zoom-in / reencuadre) o hay reducción fuerte, bilineal pierde nitidez o produce *aliasing* | [cuda.rs](../../../app/src/backend/cuda.rs#L250-L320) |
| **Espacio de trabajo del color** | **Display-referred sRGB 8-bit (`0..255` -> `0..1`)**: `brightness` sumado (`+0.45`), `exposure` multiplicado antes de linearizar gamma (`2.2`), `contrast` lineal `(x - 0.5) * c + 0.5` | (1) `Exposición` no equivale a pasos reales (*EV stops*) porque actúa en gamma sRGB; (2) `Brillo` aditivo lava el negro puro (`0 -> gris`); (3) `Contraste` recorta duro blancos (`>1.0`) y negros (`<0.0`) y desvía tonos/saturación | [backend.rs](../../../app/src/backend.rs#L514-L538) |
| **Temperatura / Tinte (Balance de blancos)** | Suma lineal directa en RGB gamma (`r += temp_r`, `b += temp_b`) | Tinta los negros y los blancos en vez de adaptar el iluminante multiplicativamente (Bradford / LMS) | [backend.rs](../../../app/src/backend.rs#L452-L457), [backend.rs](../../../app/src/backend.rs#L529-L531) |
| **Saturación y HSL** | `r/g/b` hacia luma BT.709 sin compresión de gama y espacio **HSL clásico** | HSL distorsiona la luminancia percibida (amarillos vs azules) y tiene saltos de tono; saturar fuerte recorta canales antes de tiempo | [backend.rs](../../../app/src/backend.rs#L355-L396), [backend.rs](../../../app/src/backend.rs#L533-L582) |
| **Balanceo de luces** | Envolvente local (~1/8 + doble box blur) + *smoothstep* en gama sRGB | Funciona bien sin halos gruesos, pero un **Guided Filter / Pirámide Laplaciana Local** en **espacio lineal** preserva aún mejor los bordes finos (ej. ramas contra cielo) sin ningún halo | [backend.rs](../../../app/src/backend.rs#L655-L845) |
| **Color Grading en CPU** | `apply_image_adjustments` procesa en CPU (Rayon) sobre el buffer renderizado tras CUDA | En 4K/5.7K añade latencia por lectura/procesado CPU en cada fotograma de vista previa y exportación | [viewer.rs](../../../app/src/viewer.rs), [export.rs](../../../app/src/export.rs) |

---

## 2. Quiénes son los referentes mundiales ("los más top") en cada disciplina

### 2.1 Ciencia del Color, Exposición, Contraste y Transformación a Pantalla (*Picture Formation*)
1. **Blackmagic Design — DaVinci Wide Gamut / DaVinci Intermediate + HDR Wheels**:
   - Referente industrial en etalonaje de cine/vídeo.
   - Clave: separa la corrección física en un espacio logarítmico/lineal amplio (**18% mid-grey en ~0.336**) y usa **HDR Wheels** que operan en **pasos de exposición logarítmicos ($2^{\text{EV}}$)** con ventanas suaves superpuestas por zonas de luminancia.
2. **ACES 2.0 / ACEScct (Academy of Motion Picture Arts and Sciences)**:
   - Estándar en VFX/cine. Introduce un *toe* suave en sombras para que el ajuste de contraste/lift no aplaste ni rompa los negros.
3. **Troy Sobotka — AgX** *(Blender / OCIO)* y **Jed Smith — OpenDRT**:
   - Líderes modernos en *Picture Formation* (reemplazando curvas 1D por canal).
   - **Problema que resuelven**: al subir exposición o contraste en RGB canal por canal, los rojos/amarillos/azules muy brillantes viran de tono (*hue skew*: amarillo->naranja, azul->morado, cian->verde neón).
   - **Solución AgX / OpenDRT**: trabajan en espacio lineal + matriz de mezcla (*inset*) y aplican **desaturación progresiva de altas luces** (*highlight desaturation*) + **preservación de tono**, logrando que las luces intensas converjan orgánicamente hacia el blanco como la película física.
4. **Aurélien Pierre — darktable (*Scene-Referred Linear Workflow*: `Filmic RGB`, `Sigmoid`, `Tone Equalizer`, `Color Balance RGB`)**:
   - Referente open-source más avanzado en matemática fotográfica física.
   - Claves:
     - **Linealización (`EOTF` -> lineal)**: todo ajuste de exposición, balance de blancos y mezcla de luz ocurre donde `2× valor = 2× fotones`.
     - **Sigmoid Display Transform**: curva log-logística continua con pivote en gris medio (`0.18`) que evita para siempre el clipping duro (`> 1.0`) y mantiene contraste medio natural.
     - **Tone Equalizer con Guided Filter** *(He, Sun, Tang)*: sustituye los antiguos sliders destructivos de *Sombras/Luces* por un filtro guiado de coste lineal $O(N)$ que sigue exactamente los bordes de la imagen original (cero halos en siluetas) mientras comprime rango dinámico.
5. **Björn Ottosson — OKLab / OKLCH (2020)**:
   - Espacio perceptual moderno basado en respuestas de conos `LMS` con raíz cúbica.
   - Resuelve los fallos históricos de CIELAB (el famoso salto azul->morado) y HSL: modificar **Croma (`C`)**, **Luminosidad (`L`)** o **Tono (`H`)** en **OKLCH** mantiene constante el tono percibido y la claridad aparente, y es trivial/baratísimo de ejecutar en GPU (CUDA/WGSL/GLSL).
6. **Adobe Camera Raw / Lightroom (*Local Laplacian Filters* — Paris et al.)**:
   - Estándar fotográfico para **Clarity** (contraste local de tonos medios sin halos), **Texture** (micro-contraste de alta frecuencia que respeta piel y bordes fuertes) y **Highlights/Shadows** mediante pirámides laplacianas multi-escala.

### 2.2 Filtros GPU, Escalado, Nitidez y Eliminación de Banding
1. **`libplacebo` / `mpv` (`gpu-next`, Haas et al.)**:
   - Motor de renderizado de vídeo más avanzado en tiempo real sobre Vulkan/DX11/Metal.
   - Técnicas top que utiliza:
     - **KrigBilateral**: reconstrucción de croma `4:2:0` usando la luminancia `Y` de alta resolución como guía estadística (elimina sangrado de color en bordes).
     - **EWA Lanczos / Lanczos / Mitchell-Netravali + Linear/Sigmoid Light Scaling**: evita el emborronado y el *ringing* oscuro/claro al escalar en luz gamma.
     - **Debanding adaptativo (`deband`)**: difuminado multi-radio con detección de gradiente + *dithering* (Blue Noise / triángulo) para borrar escalones en cielos de 8 bits.
     - **SSimSuperRes**: superresolución basada en similitud estructural (`SSIM`) guiada por la imagen de entrada sin alucinaciones de IA.
2. **AMD FidelityFX CAS (Contrast Adaptive Sharpening)**:
   - Estándar en tiempo real: adapta dinámicamente la ganancia por píxel según el rango local (`min/max`), enfocando zonas con detalle medio y suprimiendo *halos*/*ringing* en bordes de alto contraste.
3. **Artoriuz — FSRCNNX / KrigBilateral** y **bloc97 — Anime4K**: shaders de redes neuronales ligeras en tiempo real sobre GPU para recuperar micro-textura en 4–8 ms.

### 2.3 Reducción de Ruido (Denoise) y Mejora Temporal / IA
1. **Neat Video (ABSoft)**: referencia comercial en cine y documental. Perfilado de ruido separado en **eje temporal** (varios frames alineados por compensación de movimiento) + **eje espacial por bandas de frecuencia** (`luma` vs `chroma` por separado).
2. **MVDegrain (VapourSynth / Avisynth — Fizick / HolyWu)** y **BM3D / VBM4D (Dabov et al.)**: algoritmos de bloques coincidentes con compensación de movimiento (*Block-Matching + Optical Flow*) — la referencia matemática en restauración temporal sin estelas (*ghosting*).
3. **NVIDIA Optical Flow + TensorRT / Maxine Video Effects / DaVinci Neural Engine / Topaz Video AI (Proteus / Nyx)**:
   - Flujo óptico por hardware en GPU NVIDIA (`NVOF`, presente en RTX como tu `RTX A1000`) + inferencia **TensorRT FP16** para superresolución o reducción de ruido sin artefactos temporales.
4. **Truco profesional contra el efecto "cera/plástico"**: tras una limpieza fuerte, reintroducir un micro-grano orgánico fino o *dithering* sutil al final del pipeline devuelve sensación de nitidez natural y oculta el *banding* residual.

---

## 3. Cómo mejorar el sistema de Brillo, Exposición, Contraste y Color en ReverseDJI

La mejora más transformadora (por encima de añadir más sliders) es cambiar **la matemática interna** de **Display-Referred sRGB 8-bit** a **Scene-Referred Lineal + Transformada Perceptual (OKLab / Sigmoid-AgX)**:

### 3.1 Orden y ecuaciones recomendadas para el nuevo motor de color (en `float3` lineal)

1. **Decodificación `P010` / 10-bit (opcional en preview, obligatoria en Export Calidad Alta/Máxima)**:
   - Leer `yuv420p10le` -> `p010le` en FFmpeg y subirlo a CUDA como textura `16-bit` (`u16 >> 6` -> `[0.0, 1.0]` flotante).
   - **Croma guiada por luma (KrigBilateral ligero / Bilateral Chroma Upsampling)**: al convertir `4:2:0` -> RGB en CUDA, ponderar los 4 vecinos UV por la similitud de luma `|Y_center - Y_neighbor|` en lugar de bilineal ciego. Mejora inmediatamente la nitidez de bordes de color (~1–2 ms extra en GPU).
2. **Linealización (`EOTF`) antes de procesar**:
   - Convertir sRGB/Rec.709 gamma -> **Luz lineal** (`pow(c, 2.2)` o función exacta BT.709/sRGB EOTF) en `f32` sin *clamping* temprano (permitir valores `> 1.0`).
3. **Exposición (`EV`) y Balance de Blancos (`Temp` / `Tinte`) físicos**:
   - **Exposición (`EV`)**: $\text{rgb} \leftarrow \text{rgb} \cdot 2^{\text{EV}}$ en **luz lineal**. Subir `+1 EV` equivale exactamente a abrir un paso el diafragma en cámara, sin lavar negros ni cambiar saturación artificialmente.
   - **Temperatura y Tinte (Adaptación Cromática Bradford / LMS)**: en lugar de sumar constantes RGB (`r + c`), multiplicar canales vía matriz **LMS (Bradford/CAT02)** calibrada en Kelvin (`2000K..12000K`) y *Tinte* (`verde <-> magenta`). Los negros se quedan neutros y las pieles no se tiñen artificialmente.
4. **Contraste con Pivote Logarítmico + Curva en S (sin clipping)**:
   - Operar alrededor del gris medio lineal (`pivot = 0.18`):
     $$\text{out} = \text{pivot} \cdot \left(\frac{\text{rgb}}{\text{pivot}}\right)^{\text{contrast}}$$
   - Aplicado sobre **luminancia** (o mezcla luminance + per-channel controlada) para que subir contraste no dispare la saturación neón ni queme cielos.
5. **Balanceo de luces / Sombras / Luces con Guided Filter (`He, Sun, Tang`)**:
   - Sustituir el doble *box blur* actual de `apply_light_balance` por un **Guided Filter lineal** usando la propia imagen de luminancia como guía (coste $O(N)$ en 4 pasadas separadas).
   - Ventaja clave: en siluetas con fuerte contraluz (montañas contra cielo, ventanas, personas frente a sol), **el filtro guiado sigue el contorno exacto** sin crear ningún halo ni reducir contraste local.
6. **Brillo perceptual / Curva gamma en OKLab (`L`)**:
   - Mover **Brillo** como desplazamiento no lineal / potencia de **Claridad perceptual `L` en OKLab** (suave en tonos medios, anclado en `0.0` y `1.0`), evitando el efecto "lavado gris" en sombras oscuras.
7. **Saturación / Vibrance y HSL en `OKLCH` (`L, C, H`)**:
   - Reemplazar `rgb_to_hsl`/`hsl_to_rgb` por **`RGB_lineal -> OKLab -> OKLCH`**:
     - `Vibrance` (saturar más los colores apagados y proteger pieles/tonos ya muy saturados).
     - `HSL` de 8 bandas con tonos uniformes y sin cambios bruscos de claridad percibida.
8. **Tone Mapping final (*Picture Formation* tipo `AgX` / `Sigmoid`) + Protección de Gamut**:
   - Antes de volver a sRGB `[0, 1]`, comprimir valores `> 1.0` (que hayan subido tras `Exposición +`, `Contraste +` o `Luces +`) mediante una **curva Sigmoid con desaturación progresiva de altas luces**, para que nunca aparezcan manchas planas ni cortes de color neón.
9. **Claridad / Textura (*Local Contrast* multi-escala)** y **Debanding + Dithering triangular**:
   - Separación en 2 frecuencias mediante Guided Filter: **Textura** (radio pequeño, resalta microdetalle sin halos) y **Claridad** (radio medio en tonos medios).
   - Al cuantificar de `f32 -> u8` (o antes de enviar a `yuv420p` en export), añadir **dithering triangular TPDF (`±0.5 LSB`)** para eliminar el *banding* en degradados de cielo y agua.

---

## 4. Priorización inicial para ReverseDJI (Coste vs Impacto Visual)

| Prioridad | Mejora concreta | Impacto visual | Coste / Riesgo |
|---|---|---|---|
| **P0 (Máximo ROI)** | **Mover todo el Color Grading a kernel CUDA (`f32` lineal)** con EOTF, Exposición física $2^{\text{EV}}$, Contraste con pivote `0.18`, Bradford WB, OKLCH + Sigmoid rolloff + CAS | Salto enorme en fidelidad cinematográfica + **acelera vista previa y export 4K/8K** al evitar copiar frames a CPU | Medio (modular en `cuda.rs` + fallback CPU/wgpu equivalente) |
| **P0** | **Decodificación `P010` 10-bit en Exportación + Dithering TPDF (`f32 -> u8`)** + *chroma-aware upsampling* en CUDA | Elimina *banding* en cielos/agua en tus `.OSV` 10-bit y mejora bordes de color | Bajo-Medio |
| **P1** | **Guided Filter** en `Balanceo de luces` + nuevos sliders **Claridad** y **Textura** (y **Vibrance** / **Negros** / **Blancos**) | Recuperación de sombras/luces nivel Lightroom/darktable sin ningún halo | Bajo-Medio |
| **P1** | **Remuestreo Bicúbico Catmull-Rom / Lanczos-2 en `cuda.rs`** (especialmente en Reencuadre con zoom y Export) | Imagen visiblemente más crisp/definida en exportaciones reencuadradas respecto al muestreo bilineal actual | Bajo (15 líneas PTX/WGSL) |
| **P2** | **Soporte de LUTs 3D (`.cube`) con interpolación tetraédrica** + **Color Recovery automático D-Log M** (compatible con material DJI) | Flujo profesional directo para grabaciones en `D-Log M` y looks cinematográficos | Bajo-Medio |
| **P2** | **Debanding (`deband`) en exportación** + opción de **Modo Nocturno IA / Flow (`nlmeans` o TensorRT / NVOF)** para clips con mucho ruido | Limpieza extrema en grabaciones nocturnas 360° | Medio |
