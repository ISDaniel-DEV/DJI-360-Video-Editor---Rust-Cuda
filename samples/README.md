# Catálogo de Muestras (`samples/`)

> **Importante**: Todo archivo binario en `samples/osv/`, `samples/exports/` y `samples/app-binaries/` está **ignorado en `.gitignore`**. Solo se versiona este catálogo en Markdown.

## Convención de nombres recomendada
- `samples/osv/`: `OSV-001_<modelo>_<resolucion>_<fps>_<nota>.osv`
- `samples/exports/`: `EXP-001_<origen>_<modo>_<nota>.mp4`
- `samples/app-binaries/`: `APP-001_<nombre>_<plataforma>_<version>.<ext>`

## Registro de muestras

| ID | Ruta local (ignorada en Git) | Tipo | Características (resolución, fps, tamaño, versión) | Notas / Qué probar |
|---|---|---|---|---|
| `OSV-001` | `D:\DCIM\CAM_001\CAM_20260725182409_0033_D.OSV` | `.OSV` | 376,616,174 B (~359 MiB), 2×`hvc1` + `mp4a` + 2×`djmd` + 2×`dbgi` + `camd` | Muestra principal ligera para inspección de átomos y demuxing |
| `LRF-001` | `D:\DCIM\CAM_001\CAM_20260725182409_0033_D.LRF` | `.LRF` | 22,323,950 B (~21.3 MiB), 1×`avc1` + `mp4a` + 2×`djmd` + `camd` | Proxy de baja resolución correspondiente a `OSV-001` |
| `OSV-002`..`008` | `D:\DCIM\CAM_001\CAM_20260725*_0034..0040_D.OSV` | `.OSV` + `.LRF` | 7 pares adicionales en `D:\DCIM\CAM_001\` (entre 788 MB y 10.28 GB) | Validación cruzada de duración, resoluciones y timestamps |
| `APP-001` | `E:\DJI Studio\1.0.0.25947\` | App Desktop Windows | Versión `1.0.0.25947` (`DJI Studio.exe`, Qt 6 + FFmpeg 7 + DLLs `mtmd_*`, `stitch_with_sym.dll`, `oqb101_proto.dll`) | App oficial de referencia para demuxer, protobuf `oq101`, IMU y stitching |

