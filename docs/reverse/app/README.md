# Ingeniería Inversa — App Original

Notas de análisis sobre la aplicación original de DJI que edita archivos `.osv` (UI/UX, librerías nativas, shaders, SDKs y flujos internos).

## Índice de áreas a investigar
- **Identificación de la app de referencia**: nombre exacto, versión, plataforma (Android/iOS/Windows/macOS).
- **Librerías y módulos nativos**: `.so`, `.dll`, `.dylib`, `.framework` responsables de demuxing `.osv`, stitching, IMU y renderizado.
- **Shaders y pipeline gráfico**: shaders GLSL/Metal/HLSL/Vulkan para fisheye -> equirectangular, blending y reframe.
- **Flujos de usuario a replicar/mejorar**: importación, timeline, keyframes, estabilización y exportación.

## Hallazgos registrados

### [VERIFICADO] Inventario inicial de DJI Studio Windows (`APP-001`)
- **Fuente**: Inspección directa de `E:\DJI Studio\` y `E:\DJI Studio\1.0.0.25947\` (2026-12-11).
- **Versión instalada**: `1.0.0.25947` (`DJI Studio.exe`, 47,457,464 bytes; launcher raíz `2,794,168` bytes).
- **Stack base observado**:
  - UI/Render: **Qt 6** (`Qt6Core.dll`, `Qt6Quick.dll`, `Qt63DRender.dll`, `Qt6ShaderTools.dll`, `Qt6OpenGL.dll`), con recursos QML cifrados en `resource/qml.enc`, `qml_config.enc`, `qml_controls.enc`.
  - Media I/O: **FFmpeg** (`avcodec-61.dll`, `avformat-61.dll`, `avutil-59.dll`, `swscale-8.dll`, `swresample-5.dll`) + `mltframework-win.dll` + `libvpl.dll`.
  - Visión/IA: `opencv_world4100.dll`, `opencv_world345.dll`, `MNN.dll`, `nvinfer_10.dll`, `cudart64_12.dll`.
- **DLLs críticas para ingeniería inversa de `.osv` y 360°**:
  - Contenedor y metadatos: `mtmd_mp4atomparser.dll` (574 KB), `mtmd_extractor.dll` (3.05 MB), `mtmd_ffmpeg_wrapper.dll` (302 KB), `mtmd_cjson.dll`.
  - Schemas Protobuf compilados: `oqb101_proto.dll` (2.91 MB — coincide con `dvtm_oq101.proto` detectado en el átomo `Xtra` de `OSV-001`), además de `acb202_proto.dll`, `acb203_proto.dll`, `acb204_proto.dll`, `hgb212_proto.dll`, `wab*_proto.dll`, `wmb261_proto.dll`, `assemble_proto.dll`, `analysis_proto.dll`, `library_proto.dll`.
  - Stitching, calibración y estabilización: `stitch_with_sym.dll` (4.24 MB — nombre sugiere símbolos presentes), `dual_fisheye_video_eis_win.dll` (11.91 MB), `pano_selfcali.dll` (1.73 MB), `mtmd_panorama.dll` (2.31 MB), `mtmd_ext_gl.dll` (6.30 MB), `effect.dll` (63.54 MB).
  - Shell Windows: `ThumbnailProvider.dll`, `QuickLookDaemon.exe`, `QuickLookHelper.dll`.
- **Impacto**: `oqb101_proto.dll`, `mtmd_mp4atomparser.dll`, `stitch_with_sym.dll` y `dual_fisheye_video_eis_win.dll` son los objetivos prioritarios para entender el parseo exacto de `djmd`, `camd`, calibración y EIS.

### [VERIFICADO] Exports, arquitectura de stitching y shaders GLSL en `APP-001`
- **Fuente**: [inspect_pe_dll.py](../../../research/scripts/inspect_pe_dll.py) y [extract_glsl_shaders.py](../../../research/scripts/extract_glsl_shaders.py) sobre `stitch_with_sym.dll`, `mtmd_panorama.dll`, `dual_fisheye_video_eis_win.dll` y `pano_selfcali.dll`.
- **Pipeline real observado en DJI Studio**:
  1. `dual_fisheye_video_eis_win.dll` (30 exports C++ mangled): calcula las mallas CPU deformadas por lente y calibración/rolling-shutter (`EisGetCpuMeshForPanoAndRollingShutterCalibrationCameraMaster/Slave`, `EisGetCpuMeshForEisFThetaCameraMaster/Slave`) y matrices de estabilización (`EisGetMatrixForEisAndHorizontal`, `DirectionLock`, `ForwardView`, `Protagonist`, `TiltRecovery`).
  2. `stitch_with_sym.dll` (7,777 exports, **195 shaders GLSL** extraídos en `research/dumps/shaders/stitch_with_sym/`): implementa flujo óptico en la zona de solapamiento (`DisFlowOpt`, `CalcFlowThreshShader`), warping de costura y fusión multibanda (`BandBlendV2Shader`, `CompensateSeamsShader`).
  3. `mtmd_panorama.dll` (6,007 exports, **59 shaders GLSL** extraídos en `research/dumps/shaders/mtmd_panorama/`): renderiza las dos texturas fisheye (`tex0`, `tex1`), la tira de costura (`tex2`), compensación `YCrCb` en transición (`CompensateFloatBuffer` / `gainmapTexUp` / `gainmapTexDn`), corrección de distorsión en reframe (`mtmd_panorama_022.vert`) y rotación esférica equirectangular (`mtmd_panorama_044.frag`).
  4. `pano_selfcali.dll` (87 exports): autocalibración dinámica entre lentes (`pano_selfcali_feed_stereo_pair`, `uv2xyz_ftheta_without_distort`, `omni_param.fx`).


