# Ingeniería Inversa — Stitching, Calibración y Estabilización

Investigación de la matemática y pipeline visual que transforma el video crudo `.osv` en una esfera 360° estabilizada y reencuadrable.

## Preguntas clave de esta carpeta
- Geometría exacta de las dos lentes fisheye (intrínsecos, FOV, offsets, rotación relativa).
- Cómo se interpreta la telemetría IMU (ejes, escala, frecuencia, sincronización con PTS de video).
- Estrategia de blending en la costura (máscara alfa, feathering, compensación de exposición/color entre lentes, optical flow).
- Cómo funcionan *Horizon Lock* / *FlowState* y el reencuadre por keyframes.

## Hallazgos registrados

### [VERIFICADO] Calibración Dual-Fisheye e IMU en `OSV-001` (`dvtm_oqb101.proto` / `dvtm_library.proto`)
- **Fuente**: Decodificación de `Track #4 (djmd)` `Sample 0` de `OSV-001` con [decode_osv_proto.py](../../../research/scripts/decode_osv_proto.py).
- **Calibración de lentes embebida por clip (`stream_meta.pano_dewarp_params`)**:
  - Cada archivo `.OSV` trae sus parámetros exactos de calibración para **ambas lentes (`master` y `slave`)** y múltiples modos/distancias (`native_refine_*`, `native_refine_far_07..16_*`, `lens_guards_*`, `water_proof_*`, `native_*`).
  - Campos verificados en `native_refine_master` / `native_refine_slave` de `OSV-001`:
    - Intrínsecos (`3840x3840`): `fx≈1046.8..1048.7`, `fy≈1046.6..1048.4`, `cx≈1913.1..1913.8`, `cy≈1917.9..1921.4`.
    - Modelo y distorsión: `lens_model = 8.0`, radial `k1..k5`, tangencial `p` / `tangent_coeff` (2 floats).
    - Extrínsecos: `yaw/pitch/roll` (`master: -0.215° / 90.147° / -0.073°`, `slave: 179.996° / 90.331° / -0.393°`) y cuaternión `cam_extri_q` (`w, x, y, z`).
    - Máscara de oclusión: `occlusion_pt_x` y `occlusion_pt_y` (14 puntos por lente, en el borde inferior alrededor de `y≈2845..3735`).
  - Además `clip_meta` incluye `distortion_coefficients` (4 floats), `sensor_readout_time = 24020639` (~24.02 ms), `sensor_read_direction = LEFT_TOP`, `ITD_value`, `LRO_value`, `imu_sampling_rate = 1000` Hz.
- **Telemetría IMU por frame (`frame_meta.imu_frame_meta`)**:
  - `IMU_attitude_after_fusion.current_frame` contiene `timestamp`, `vsync` y un array **`attitude`** con múltiples cuaterniones `(w, x, y, z)` suavizados por frame (útil para estabilización + compensación de rolling shutter), además de `camera_attitude` y `camera_acc`.
- **Pendiente**:
  - Confirmar la ecuación exacta de proyección correspondiente a `lens_model = 8.0` en `stitch_with_sym.dll` / `dual_fisheye_video_eis_win.dll` (y comparar con `Kemerd/OpenOSV`).
  - Verificar cómo `PanoDewarpParams` selecciona entre `native_refine`, `lens_guards` o `far_XX` según `extri_lens_mode` / distancia de costura.

### [VERIFICADO] Validación multi-muestra (`OSV-001`..`OSV-008`) y extracción de shaders de costura/esfera
- **Validación en 8 muestras** ([verify_osv_batch.py](../../../research/scripts/verify_osv_batch.py)):
  - Las 8 grabaciones (`3840×3840@29.97` y `3000×3000@59.94`, hasta `9.8 GiB` usando `co64`) usan `lens_model = 8.0`, 24 perfiles en `pano_dewarp_params` e IMU a `1000 Hz` (`~34` cuaterniones/frame a `29.97 fps`, `~16–17` a `59.94 fps`).
- **Shaders clave extraídos en `research/dumps/shaders/`**:
  - `mtmd_panorama_044_0x116cb0.frag`: fórmula exacta de coordenadas esféricas equirectangulares (`theta = y * PI`, `phi = 2*PI - x * 2*PI`).
  - `mtmd_panorama_022_0x0fc6d0.vert` + `023_0x0fd5f0.frag` / `025_0x102a60.frag`: renderizado dual-fisheye + tira central `tex2` + compensación de color `YCrCb` + mapa solar `tex4` + corrección de de-distorsión en perspectiva.
  - `stitch_with_sym_182_0x28f5b0.comp` / `183_0x290980.comp`: warping por flujo óptico (`img_flow_l2r`, `flow_thre`, `blend_r`/`blend_l`) de las tiras de costura.
- **Referencia externa**. `Kemerd/OpenOSV` documenta el modelo Kannala–Brandt de cinco términos y la interpolación SLERP de cuaterniones IMU.

### [VERIFICADO] Primera panorámica de `OSV-001` y mezcla por bandas de `APP-001`

El [informe de proyección y costura](model-8-and-seam.md) contiene el PoC sobre frames reales, la comparación de cuatro variantes y los offsets de los shaders de deformación y mezcla. La fórmula tangencial exacta y el ajuste de costura píxel a píxel siguen abiertos.

