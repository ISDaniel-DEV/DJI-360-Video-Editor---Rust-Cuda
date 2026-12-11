# Arquitectura de la Nueva Aplicación (`app/`)

> **Estado**: Pendiente de definir stack tecnológico tras inspeccionar el formato `.osv` y confirmar plataforma objetivo.

## Módulos lógicos previstos
Independientemente del lenguaje/framework elegido, el editor se dividirá en módulos desacoplados:

1. **`demuxer/`**: Lectura de `.osv` (video streams, audio, calibración y paquetes IMU).
2. **`calibration-imu/`**: Parser de parámetros de lente e integrador/filtro de cuaterniones IMU para estabilización y horizonte.
3. **`renderer/` (GPU)**: Decodificación hardware + shaders de proyección dual-fisheye -> esfera 360° -> equirectangular / cámara perspectiva (reframe).
4. **`timeline/`**: Modelo de proyecto, cortes (trim), keyframes de cámara (yaw/pitch/roll/FOV) e interpolación.
5. **`exporter/`**: Renderizado offline y muxing con metadatos espaciales 360° o salida plana.
6. **`ui/`**: Reproductor interactivo 360°, controles de reframe, timeline y diálogo de exportación.
