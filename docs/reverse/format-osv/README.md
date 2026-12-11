# Ingeniería Inversa — Formato `.osv`

Investigación del contenedor `.osv`, árbol de átomos ISOBMFF/MP4, streams de video/audio y pistas/átomos propietarios de metadatos y telemetría.

## Checklist de inspección inicial (cuando haya una muestra)
1. Inspección con `ffprobe -show_format -show_streams -show_data` y volcado de estructura de cajas MP4 (`moov`, `trak`, `udta`, `meta`, `uuid`, `mdat`).
2. Identificación de cuántas pistas de video existen (dual stream vs stream combinado, proxy LRV).
3. Localización de metadatos de calibración, modelo de cámara, orientación inicial e IMU/gyro.
4. Validación comparativa con al menos 2 muestras distintas (p. ej. distinta resolución/fps o modo de grabación).

## Hallazgos registrados
> Aún no hay hallazgos registrados.
