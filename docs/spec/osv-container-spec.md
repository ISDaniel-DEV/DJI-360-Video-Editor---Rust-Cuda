# Especificación del Contenedor `.osv` (`osv-container-spec`)

> **Estado**: `[VERIFICADO]` en 8 muestras reales (`OSV-001`..`OSV-008` de Osmo 360, `359 MiB` a `9.8 GiB`, firmware `10.00.25.29`, proto `dvtm_oq101.proto` v`2.0.8` / lib `02.01.15`) e implementado en [app/src/osv.rs](../../app/src/osv.rs).
> **Evidencia**: [inspect_osv_atoms.py](../../research/scripts/inspect_osv_atoms.py), [inspect_osv_payloads.py](../../research/scripts/inspect_osv_payloads.py), [verify_osv_batch.py](../../research/scripts/verify_osv_batch.py).

## 1. Resumen del contenedor
- **Tipo base**: ISOBMFF / MP4 (`ftyp` `major=isom`, `minor=512`, `compat=['isom', 'iso2', 'mp41']`).
- **Orden top-level**: `ftyp` -> `free` -> `free` -> `mdat` -> `moov` -> `camd`.
- **Soporte > 4 GiB**: Los archivos mayores de 4 GiB usan `mdat` con `size32 == 1` (tamaño 64-bit extendido) y cajas **`co64`** (offsets de 64 bits) en lugar de `stco`. El demuxer en Rust (`osv.rs`) soporta tanto `stco` como `co64`.

## 2. Mapa de pistas (`moov/trak`)
Todas las muestras `.OSV` verificadas contienen exactamente **7 pistas**:

| Índice | Handler | Códec / FourCC | Características verificadas | Función |
|---|---|---|---|---|
| 1 | `vide` (`VideoHandler`) | `hvc1` (HEVC) | `3840×3840 @ 29.97 fps` (`stts=(628, 1001)`) o `3000×3000 @ 59.94 fps`, Main 10 (**10-bit** YUV420), `colr=nclx` BT.709 | Lente secundaria (`slave`, `0:v:0`) |
| 2 | `vide` (`VideoHandler`) | `hvc1` (HEVC) | Misma resolución, fps y profundidad de color que pista 1 | Lente principal (`master`, `0:v:1`) |
| 3 | `soun` (`SoundHandler`) | `mp4a` (AAC) | `48000 Hz`, 1024 muestras/frame | Pista de audio |
| 4 | `meta` (`CAM meta`) | `djmd` | Protobuf `.oqb101.ProductMeta` (1 muestra por frame de video) | `Sample 0`: `ClipMeta` + `StreamMeta` (`PanoDewarpParams` 24 perfiles) + `FrameMeta` (`IMU_attitude_after_fusion`). Resto: `FrameMeta` (~922 B) |
| 5 | `meta` (`CAM meta`) | `djmd` | Protobuf `.oqb101.ProductMeta` (1 muestra por frame de video) | `StreamMeta` + `FrameMeta` de la segunda lente (exposición/ISO/temp, sin array IMU) |
| 6 | `meta` (`CAM dbgi`) | `dbgi` | Protobuf `dbginfo_oq101.proto` v`2.0.2` (~8.9–9.5 KB/frame) | Telemetría interna de depuración del sensor (`OV68A40`) |
| 7 | `meta` (`CAM dbgi`) | `dbgi` | Protobuf `dbginfo_oq101.proto` v`2.0.2` (~8.9–9.5 KB/frame) | Telemetría interna de depuración de la segunda lente |

### Nota sobre `.LRF` (Low Resolution File)
- El proxy `.LRF` acompañante (`LRF-001`) contiene **1 sola pista de video `avc1` (H.264)**, `1×mp4a`, `2×djmd`, `0×dbgi`, `udta` y `camd`.

## 3. Metadatos en `moov/udta` y caja `camd`
- `moov/udta/meta/ilst`: `©too` (`"Osmo 360"`), `covr`, `snal`, `tnal` (miniaturas JPEG embebidas).
- `moov/udta/Xtra`: etiqueta `WM/Category` (`pb_file:dvtm_oq101.proto;model_name:OQ001;pb_version:2.0.8;pb_lib_version:02.01.15;`).
- `moov/udta/fsid`: ruta original en cámara (`/mnt/media_rw/emulated/DCIM/...`).
- **Caja top-level `camd`** (al final del archivo, ~691 KB): contenedor MP4 completo embebido (`ftyp` + `free` + `mdat` + `moov` con 2 `trak`s) con copias de los paquetes `dvtm_oq101.proto`.

## 4. Notas de implementación verificadas en Rust (`app/src/osv.rs`)
1. Parsear átomos ISOBMFF de 32 y 64 bits (`size32 == 1`), `stco` y `co64`.
2. Para modos `3000×3000` (6K @ 59.94 fps) con calibración declarada `3840×3840`, aplicar `convert_osmo_6k(digital_focal)` usando `clip_meta.digital_focal_length` (`~800..860`).
3. Deserializar `djmd` directamente con `prost` usando los descriptores de `dvtm_oqb101.proto` y `dvtm_library.proto`.
