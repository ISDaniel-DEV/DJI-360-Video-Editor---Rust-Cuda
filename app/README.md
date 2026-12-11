# ReverseDJI · Editor 360°

Reproduce las dos pistas HEVC de una grabación DJI Osmo 360 en un mismo reloj. Lee la calibración del archivo y proyecta cada par de fotogramas a una cámara virtual que puedes orientar durante la reproducción.

## Abrir en Windows

La compilación release actual está en `target/release/reversedji.exe` (y compilaciones previas en `target/editor-audio/release/reversedji.exe`). Usa **Importar OSV** o arrastra un archivo a la ventana. También se puede pasar la ruta como argumento.

- El panel **Medios** conserva los clips importados durante la sesión. Selecciona una miniatura para volver a abrir ese clip.
- Usa los controles bajo el visor o la barra espaciadora para reproducir y pausar.
- En **Inspector → Vista** puedes alternar entre **Reencuadre** y **Esfera**, gestionar keyframes y ajustar **Costura y calibración** (`Corrección tangencial`, `Máscara de oclusión` y `Suavizado de costura`).
- En **Inspector → Movimiento** selecciona la estabilización IMU (`Desactivada`, `Suavizar movimiento`, `Nivelar horizonte`, `Dirección fija`) o el seguimiento de sujeto.
- En **Inspector → Clip** selecciona la **Aceleración GPU** (`Automático`, `CUDA (NVIDIA)`, `GPU Portátil (wgpu)` o `CPU`), el **Códec de exportación** (`H.264`/`HEVC` CPU o `NVENC`), el rango de exportación y el volumen.
- **Exportar MP4** funciona tanto en modo **Reencuadre** como en modo **Esfera** (exporta equirectangular 360° con átomos espaciales `st3d`/`sv3d`).
- Arrastra sobre la imagen o usa las flechas para girar.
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

- Validado con `OSV-001`, con pistas de 3840 × 3840 y calibración del mismo tamaño. Las pistas con un tamaño distinto al de la calibración requieren validar su conversión de coordenadas.
- FFmpeg decodifica y entrega las dos lentes juntas a resolución de previsualización. El visor exige pistas con cadencia fija, misma temporización y sin desplazamientos de composición. La proyección radial y el blending angular se ejecutan en CPU.
- La costura es provisional. La corrección tangencial y la máscara de oclusión están pendientes de validación.
- La pista original se reproduce en el dispositivo de sonido predeterminado. Cambiar la orientación de la cámara conserva la mezcla del archivo. La estabilización, los keyframes, la exportación y los backends CUDA y wgpu son hitos posteriores.
- La línea de tiempo contiene un clip activo para reproducir y buscar fotogramas. Los cortes y el montaje de varias pistas son hitos posteriores.

## Verificar búsqueda con OSV-001

Define `REVERSE_DJI_TEST_OSV` con la ruta de `OSV-001` y `REVERSE_DJI_FFMPEG` con la del decodificador local. La prueba compara el par número 73 por decodificación continua y por búsqueda directa, y comprueba que se puede abrir el último par.

```powershell
cargo test --release --locked --manifest-path app/Cargo.toml seek_matches_continuous_decode -- --ignored
```

Para comprobar también la reproducción de audio, la pausa y la búsqueda en el dispositivo de salida, ejecuta las pruebas con la misma muestra. La prueba del dispositivo usa volumen cero.

```powershell
cargo test --release --locked --manifest-path app/Cargo.toml -- --ignored --test-threads=1
```
