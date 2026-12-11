# Glosario Técnico (`GLOSSARY`)

Términos clave del proyecto para mantener un vocabulario consistente entre chats.

- **`.osv`**: Extensión de archivo de video 360° generada por cámaras DJI 360 (p. ej. Osmo 360). Basado típicamente en contenedor ISOBMFF/MP4 con pistas de video, audio y metadatos/telemetría propietarios (pendiente de verificación exacta en muestras reales).
- **Dual-Fisheye**: Video crudo compuesto por las dos lentes gran angular (~180°–200° cada una, frontal y trasera) antes de realizar el *stitching*.
- **Equirectangular (ERP)**: Proyección esférica 2:1 (360° horizontal × 180° vertical) estándar para video 360°.
- **Stitching**: Proceso geométrico y fotométrico de proyectar ambas imágenes fisheye al espacio esférico 3D, alinearlas, corregir distorsión/viñeteo y mezclar la zona de solapamiento (seam).
- **IMU (Inertial Measurement Unit)**: Sensor de giroscopio y acelerómetro cuyas lecturas se graban sincronizadas con el video para estabilización electrónica y nivelación de horizonte (*HorizonSteady*).
- **Reframe (Keyframing)**: Conversión de un video 360° en un video plano tradicional (16:9, 9:16, etc.) animando orientación (yaw/pitch/roll) y campo de visión (FOV / Tiny Planet) en una línea de tiempo.
- **ISOBMFF / Atom / Box**: Estructura jerárquica de bloques (`ftyp`, `moov`, `mdat`, `trak`, `udta`, `meta`, etc.) usada por MP4/MOV y derivados.
- **LRV / LRF**: Video de baja resolución (*Low Resolution Video/File*) usado para previsualización fluida en timeline/móvil.
- **GSpherical / `sv3d` / `st3d`**: Estándares de metadatos espaciales en MP4/XMP para que reproductores (YouTube, VLC, etc.) reconozcan el archivo como video 360°.
