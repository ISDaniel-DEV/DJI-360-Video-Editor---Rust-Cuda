# Especificación de Calibración, IMU y Proyección (`calibration-imu-spec`)

> **Estado**. Campos de calibración e IMU verificados. Los detalles de proyección y sincronización siguen en investigación.
> [Evidencia de calibración e IMU](../reverse/stitching-projection/README.md) · [Pruebas de proyección](../reverse/stitching-projection/model-8-and-seam.md)

## 1. Modelo de cámara y calibración dual-fisheye
- **Localización [VERIFICADO]**. La primera muestra del primer `djmd` contiene `stream_meta.pano_dewarp_params`, con 24 perfiles en `OSV-001` a `OSV-008`.
- **Intrínsecos por perfil [VERIFICADO]**. `fx`, `fy`, `cx`, `cy`, `width` y `height` se expresan en las coordenadas de la calibración. Los perfiles `native_refine_master` y `native_refine_slave` de `OSV-001` incluyen `k1..k5`, `lens_model = 8.0` y 14 puntos `occlusion_pt_x/y`. Cada perfil contiene el mismo par tangencial en `p` (campo 20) y `tangent_coeff` (campo 27).
- **Extrínsecos [VERIFICADO]**. `OSV-001` contiene ángulos `yaw/pitch/roll` y `cam_extri_q` con campos explícitos `w, x, y, z`. El PoC `OSV-001` obtiene una panorámica aplicando la rotación directa de rig a lente al rayo de entrada.
- **Modo 6K `3000×3000` [VERIFICADO en `osv.rs`/`projection.rs` sobre `OSV-002`]**. Cuando las pistas de vídeo son `3000×3000` con calibración `3840×3840`, `convert_osmo_6k` aplica `resize((3000, 3000))` (escala `3000/3840 = 0.78125`) preservando los `fx/fy` reales calibrados en fábrica por lente (reduce el error MAD en costura de `24.16` a `10.43`, y `6.39` con alineación).
- **Costura centrada, oclusión y compensación de brillo [VERIFICADO]**. Mezcla simétrica centrada en `theta1 - theta0` con `use_tangent: true`, `use_occlusion: true`, `feather_tenths_deg: 30` y tabla azimutal de 32 sectores (`compute_seam_bins` -> `GpuParams::seam_bins`) en CPU, `wgpu` WGSL y `CUDA` PTX.

## 2. Formato de telemetría IMU / Giroscopio
- **Frecuencia declarada [VERIFICADO]**. `clip_meta.imu_sampling_rate` declara 1000 Hz en las ocho muestras.
- **Telemetría por frame [VERIFICADO]**. La primera pista `djmd` incluye `frame_meta.imu_frame_meta.IMU_attitude_after_fusion.current_frame`, con `timestamp`, `vsync` y una secuencia de cuaterniones `attitude`. También se observaron `camera_attitude` y `camera_acc` en `OSV-001`.
- **Convención de cuaterniones de movimiento [VERIFICADO en `motion.rs`]**. `frame_meta.camera_frame_meta.camera_attitude` se mapea mediante `Rotation::from_dji_fields(w, x, y, z) -> [z, -x, y, w]` normalizado; validado en el test `seek_matches_continuous_decode` contra el vector de gravedad de `OSV-001` (alineación `> 0.97`).
- **Sincronización [PENDIENTE]**. Verificar el uso exacto del array `IMU_attitude_after_fusion.attitude` para compensación de rolling shutter (`sensor_readout_time` = 24.02 ms en `OSV-001`).

## 3. Transformación a Equirectangular y Reframe
- **Proyección de referencia**. El componente radial Kannala–Brandt de cinco términos produce una panorámica funcional de `OSV-001` tanto en CPU (`projection.rs`) como en GPU (`backend/wgpu_gpu.rs` y `backend/cuda.rs`, paridad `<= 2` LSB). Los controles de costura exponen `tangent_coeff` (Brown `p1, p2`), polígono `occlusion_pt_x/y` y suavizado angular en tiempo real. [Modelo y resultados medidos](../reverse/stitching-projection/model-8-and-seam.md)
