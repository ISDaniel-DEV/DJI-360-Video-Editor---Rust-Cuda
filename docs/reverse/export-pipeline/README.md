# Ingeniería Inversa — Pipeline de Exportación

Análisis de cómo la app original codifica y empaqueta los videos exportados (tanto 360° equirectangular como video plano reencuadrado).

## Qué comparar con `samples/exports/`
- Contenedor, códec, perfil de color, bitrate, GOP y manejo de audio en exports oficiales.
- Cajas espaciales exactas en MP4 (`sv3d`, `st3d`, `proj`, `equi`) y/o metadatos XMP (`GSpherical`).
- Compatibilidad verificada con reproductores (YouTube, VLC, PotPlayer, QuickTime, Meta Quest).

## Documentos de referencia
- [Investigación profunda: Postprocesado, Ciencia del Color y Mejora de Calidad](postprocessing-and-color-science-research.md) — Comparativa con referentes mundiales (DaVinci DWG, ACEScct, AgX/OpenDRT, darktable/Guided Filter, OKLab/OKLCH, Lightroom Local Laplacian, `libplacebo`/CAS, Neat Video/MVDegrain/TensorRT) y hoja de ruta aplicada a `.OSV` `10-bit`.

## Hallazgos registrados

### [VERIFICADO] Auditoría de postprocesado y codificación en `APP-001` (`DJI Studio 1.0.0.25947`)
- **Fuentes analizadas**: `E:\DJI Studio\1.0.0.25947\DJI Studio.exe`, `mtmd_xplat_codec.dll`, `mtmd_panorama.dll`, `stitch_with_sym.dll`, `video_denoise.dll`, `adaptive_video_tone.dll` y los `254` shaders GLSL extraídos en `research/dumps/shaders/`.
- **Sin *sharpening* automático oculto**: ninguno de los shaders de proyección/stitching (`mtmd_panorama`, `stitch_with_sym`) aplica un filtro automático de nitidez (*unsharp mask* / CAS) por defecto.
- **Claves de definición en DJI Studio**:
  1. **Decodificación a resolución nativa completa** (`3840×3840` / `3000×3000` por lente) antes de la proyección y el reencuadre.
  2. **Pipeline de color `BT.709` / `BT.2020` con soporte `10-bit`** (`INPUT_FMT_P010`, `INPUT_FMT_YUV420P10`, `ColMat_rec709Ycc2Rgb10bit`, `ColMat_rec2020Ycc2Rgb10bit`, `SETTING_COMPOSE_COLORDEPTH` en `mtmd_xplat_codec.dll` y `DJI Studio.exe`).
  3. **Bitrate configurable alto** (`BITRATETYPE_RECOMMEND`, `BITRATETYPE_HIGH`, `BITRATETYPE_CUSTOM` en `DJI Studio.exe`).
- **Postprocesados opcionales/condicionales en DJI Studio** (no aplicados a ciegas):
  - **Reducción de ruido IA (`video_denoise.dll`, `NNDenoisePipeline`)**: controlada por `SETTING_COMPOSE_DENOISE` / `ExportDenoiseChecked` (`DENOISE_FASTER`, `DENOISE_BETTER`, fallback tradicional).
  - **Recuperación de color D-Log / D-Log M**: LUTs `colorrecovery_lut_series` solo para material grabado en `D-LOG` / `D-LOG M`.
  - **Compensación radiométrica `YCrCb` + flujo óptico en la banda de costura**: exclusiva de la zona de unión entre ambas lentes (`stitch_with_sym.dll`).

### [VERIFICADO] Diagnóstico histórico previo a P010 y la decodificación nativa en nuestro `app/src/export.rs`
1. **`Source::open(&clip.path)` en `write_timeline_mp4` y `write_mp4`**: usa `PreviewQuality::High` (`864×864` por lente) en lugar de `PreviewQuality::Original` (`3840×3840`), descartando **~95% de los píxeles originales** antes de proyectar/escalar al vídeo final.
2. **Codificación**: `H264Cpu` usa `-preset veryfast`, `H264Nvenc`/`HevcNvenc` pasan `-cq` sin `-rc vbr -b:v 0`, y `rgb24 → yuv420p` no fuerza ni etiqueta matriz `BT.709` (`bt709` / `tv`), cayendo en `BT.601`.
