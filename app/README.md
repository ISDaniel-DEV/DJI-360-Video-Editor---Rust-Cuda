# ReverseDJI · Editor 360°

Reproduce las dos pistas HEVC de una grabación DJI Osmo 360 en un mismo reloj. Lee la calibración del archivo y proyecta cada par de fotogramas a una cámara virtual que puedes orientar durante la reproducción.

## Color y exportación

1. Selecciona un clip y abre **Imagen → Básico → Luz**. Ajusta blancos, negros, intensidad, claridad y textura. Los clips nuevos con perfil 19 se interpretan provisionalmente como D-Log M. El editor intenta usar la LUT local de DJI Studio para Osmo 360 y, si falta, activa una conversión aproximada. Verifica el perfil de grabación. Puedes quitar la LUT o desmarcar la conversión. Para cargar la tabla manualmente pulsa **Usar LUT DJI Osmo 360** o define `REVERSE_DJI_OSMO_LUT` con la ruta del archivo antes de abrir el editor.
2. **Cargar LUT 3D** acepta archivos `.cube`. Ajusta su mezcla entre 0 y 100 %. Conserva el archivo en la misma ubicación al volver a abrir el proyecto. Si ya incluye la conversión de D-Log M, evita aplicarla dos veces.
3. En **Exportar → Vídeo → Profundidad** elige 8 bits (predeterminado) o 10 bits (HEVC Main 10 SDR). **Reducir bandas de color** suaviza degradados y puede atenuar el detalle fino. La vista previa es de 8 bits.

### Aceleración de color y NVENC

Con CUDA o wgpu, los ajustes de imagen usan un shader compartido de wgpu. **CPU** usa Rayon. Si falla el procesamiento en GPU, el indicador del motor muestra **color CPU**. La composición de pistas y las transferencias siguen usando memoria del sistema.

El editor prueba el FFmpeg principal antes de usar NVENC. Si su versión exige un controlador más reciente, busca `ffmpeg-nvenc.exe` junto a `reversedji.exe` o usa `REVERSE_DJI_NVENC_FFMPEG`. Automático puede recurrir a x264 o x265. En esta máquina ya está preparado. Para reproducir la configuración desde la raíz de un clon nuevo en Windows x64, después de compilar y colocar el FFmpeg principal, se puede instalar la versión compatible con estos comandos.

```powershell
python -m pip install --no-deps --only-binary=:all: --target research/dumps/ffmpeg-compat imageio-ffmpeg==0.6.0
Get-ChildItem research/dumps/ffmpeg-compat/imageio_ffmpeg/binaries -Filter 'ffmpeg*.exe' | Copy-Item -Destination app/target/release/ffmpeg-nvenc.exe
```

## Abrir en Windows

La compilación release actual está en `target/release/reversedji.exe`. Puedes arrastrar los bordes de **Medios**, **Inspector** y **Línea de tiempo** para cambiar libremente su tamaño y la app conservará esa distribución automáticamente al reiniciar (`%LOCALAPPDATA%\ReverseDJI\layout.txt`). Al abrirse, la app detecta automáticamente archivos `.OSV` en discos conectados (`DCIM\`, `DJI\`, `Videos\`, raíz de unidades `D:`–`Z:`), carpetas de usuario y `samples/`, extrayendo al instante la portada JPEG (`covr`) embebida en cada `.OSV`.

- En el panel **Medios**, pulsa **`+ Importar`** (o `Ctrl+O`) para abrir una ventana independiente con las **imágenes de portada**, duración, carpeta y tamaño de cada `.OSV` detectado (búsqueda, selección múltiple o doble clic, **`+ Carpeta`**, **`Actualizar`** y **`Archivo…`**). También puedes arrastrar archivos o carpetas `.OSV` directamente a la ventana.
- En la barra del **Visor 360°** (y en **Inspector → Clip**) puedes elegir la **Calidad de vista previa** (`Original (nativo)`, `Alta · 864p`, `Media · 640p` predeterminada o `Baja · 432p`) para ajustar nitidez o reducir la carga del ordenador sin modificar la resolución de decodificación de la exportación. En GPUs NVIDIA, tanto la decodificación/escalado (`scale_cuda` → `NV12` directo a VRAM *pinned*, sin conversión `rgb24` en CPU) como la proyección y mezcla de costura corren directamente sobre el plano `Y+UV` en GPU.
- En **Inspector → Vista → Costura y calibración** están activadas por defecto **Corrección tangencial (p1, p2)** y **Alineación y color en costura** mediante mezcla en **2 bandas de frecuencia** (`14°` en color/exposición y suavizado configurable en detalle, predeterminado `3.5°`); **Máscara de oclusión** queda opcional con transición suave (`0.001`) para evitar cortes negros en el nadir.
- **Proyectos `.rdji`, autoguardado y Proyectos recientes**:
  - En la barra superior usa **Proyecto** (**Guardar · `Ctrl+S`**, **Guardar como… · `Ctrl+Shift+S`**, **Abrir proyecto…**, **Proyectos recientes**) o el botón rápido **Guardar** para guardar todas las pistas, recortes, keyframes, vista previa, backend GPU, códec, volumen, limitador, reverb y costura en un archivo `.rdji`.
  - **Autoguardado por cada cambio y guardado de emergencia**: cada edición completada se guarda automáticamente (sobre el `.rdji` abierto o en `%LOCALAPPDATA%\ReverseDJI\recovery\autoguardado.rdji` si aún está sin guardar). Si cierras sin guardar, genera un `.rdji` de emergencia en **Proyectos recientes** y muestra **Recuperar proyecto** al abrir la app.
  - Al iniciar sin vídeo abierto, los últimos **Proyectos recientes** aparecen directamente en el lienzo central; también puedes abrir un `.rdji` arrastrándolo a la ventana o pasándolo por línea de comandos.
- Haz clic en una miniatura de **Medios** para previsualizarla, pulsa `+` para añadirla o **arrástrala directamente a cualquier pista** de la línea de tiempo (arrastrar más arriba o más abajo de las pistas actuales crea una nueva pista automáticamente).
- En la **línea de tiempo multipista (`V1`, `V2`, ...)** puedes:
  - Colocar clips en paralelo o secuencia y **mover un clip más arriba o más abajo** de los límites para crear pistas nuevas automáticamente (además de usar `+ Pista`).
  - Arrastrar los bordes izquierdo/derecho de cada clip para **recortar (`In`/`Out`)**, mover un clip a lo largo de su pista o entre pistas, **ver la forma de onda de sonido y arrastrar la línea horizontal de volumen** arriba/abajo (estilo CapCut, con lectura en **`dB`** y `%`), o pulsar en cualquier zona vacía de la línea de tiempo/regla para **deseleccionar** el clip activo.
  - Pulsar **Cortar (`B` / `S`)** para dividir un clip en la posición del cabezal, **`Q`** para cortar y borrar toda la parte previa al cabezal, **`W`** para cortar y borrar todo lo restante después del cabezal, **`Eliminar` (`Supr`/`Retroceso`)** para quitar el clip seleccionado, y **`Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`)** (o `↶` / `↷`) para **deshacer y rehacer** ediciones.
  - Usar `V` y `A` en la cabecera de cada pista para ocultar vídeo o silenciar audio, `+ Pista` para añadir más líneas y `-`/`+` o `Ctrl+Rueda` para hacer zoom.
- Usa los controles bajo el visor o la barra espaciadora para reproducir y pausar la línea de tiempo completa; pulsa o mantén **Flecha Izquierda / Derecha** para retroceder o avanzar por fracciones de tiempo (**`0.1 s`**, o **`1.0 s`** con `Shift + Flecha`).
- En **Inspector → Clip** también puedes ajustar con precisión el inicio y la duración del clip seleccionado (**Recorte del clip seleccionado**), seleccionar la **Aceleración GPU** (`Automático`, `CUDA (NVIDIA)`, `GPU Portátil (wgpu)` o `CPU`), consultar el tiempo de render en ms/fps, pulsar **Comparar CPU vs wgpu vs CUDA** y elegir el **Códec de exportación** (`H.264`/`HEVC` CPU o `NVENC`).
- En **Inspector → Audio** puedes controlar la ganancia del clip y el volumen maestro en **decibelios (`dB`)**, silenciar pista o clip, ver el pico del clip en dBFS, **normalizar el pico al techo** con un clic, activar el **limitador de intensidad máxima (`-24.0 dB` a `0.0 dB`)** y añadir **Reverb estéreo (`0%–100%` / `Seco`, `Sala`, `Amplio`)** aplicado en reproducción en vivo y exportación MP4 (`aecho` + `alimiter`).
- **Exportar MP4** renderiza la línea de tiempo completa multipista/multiclip tanto en **Reencuadre** como en **Esfera** (equirectangular 360° con átomos espaciales `st3d`/`sv3d`), respetando recortes, keyframes, estabilización IMU y pistas de audio.
- Arrastra sobre la imagen o usa `Arriba`/`Abajo` y `Alt + Izquierda/Derecha` para girar la cámara.
- Usa la rueda o el **Inspector** para ajustar giro, inclinación y campo de visión.
- Pulsa **Centrar cámara** o `R` para recuperar la vista inicial.
- Pulsa `Ctrl+O` para abrir otro archivo.

La compilación local del workspace tiene `ffmpeg.exe` junto al visor. En otra instalación, coloca una versión de FFmpeg con decodificación HEVC junto al ejecutable, indica su ruta en `REVERSE_DJI_FFMPEG` o usa una instalación visible en el `PATH`.

## Compilar

Con Rust y el enlazador del destino instalados, desde la raíz del repositorio:

```powershell
cargo build --release --locked --manifest-path app/Cargo.toml
cargo run --release --locked --manifest-path app/Cargo.toml -- 'D:\DCIM\CAM_001\CAM_20260725182409_0033_D.OSV'
```

La compilación de Windows de este workspace se hizo con Rust `x86_64-pc-windows-gnullvm` y LLVM-MinGW locales en `research/dumps/rust-toolchain`.

## Alcance del visor

- Validado con `OSV-001` (`3840×3840`) y `OSV-002` (`3000×3000`, modo 6K con sensor crop).
- La proyección esférico-plana, la estabilización IMU y la mezcla de costura corren de forma seleccionable en `CUDA`, `wgpu` o `CPU`. Quedan pendientes los LUT D-Log M y la compensación radiométrica `YCrCb` multibanda.
- La línea de tiempo soporta múltiples pistas (`V1`, `V2`, `+ Pista`), arrastrar y soltar clips, recorte (`In`/`Out`), división (`S`), movimiento entre pistas y exportación MP4 multipista con mezcla de audio.

## Verificar búsqueda con OSV-001

Define `REVERSE_DJI_TEST_OSV` con la ruta de `OSV-001` y `REVERSE_DJI_FFMPEG` con la del decodificador local. La prueba compara el par número 73 por decodificación continua y por búsqueda directa, y comprueba que se puede abrir el último par.

```powershell
cargo test --release --locked --manifest-path app/Cargo.toml seek_matches_continuous_decode -- --ignored
```

Para comprobar también la reproducción de audio, la pausa y la búsqueda en el dispositivo de salida, ejecuta las pruebas con la misma muestra. La prueba del dispositivo usa volumen cero.

```powershell
cargo test --release --locked --manifest-path app/Cargo.toml -- --ignored --test-threads=1
```
