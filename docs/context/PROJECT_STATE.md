# Estado del Proyecto (`PROJECT_STATE`)

> **Última actualización**: 2026-12-11
> **Fase actual**: `Fase 2 — Aceleración GPU dual (CUDA / wgpu), costura y exportación 360°`

## Objetivo general
Realizar ingeniería inversa del formato de video 360° **`.osv`** de DJI y de las capacidades de edición de su aplicación original, para **reconstruir una app propia de edición de archivos `.osv` 360°**.

## Qué tenemos ahora mismo
- [x] Estructura lógica de carpetas creada (`docs/`, `samples/`, `external/`, `research/`, `tools/`, `app/`).
- [x] Sistema de contexto automático entre chats configurado (`AGENTS.md`, `docs/context/`, `.agents/skills/`).
- [x] Repositorio Git y `.gitignore` configurados para proteger contra binarios pesados.
- [x] Toolkit de ingeniería inversa `morluto/rea` clonado en `external/rea/`.
- [x] App de referencia localizada (`E:\DJI Studio\1.0.0.25947\`) y catálogo de muestras `.OSV`/`.LRF` documentado (`samples/README.md`).
- [x] Árbol ISOBMFF completo de `OSV-001`..`008` y `LRF-001` verificado y consolidado en [osv-container-spec.md](../spec/osv-container-spec.md).
- [x] Schemas Protobuf oficiales (`dvtm_oqb101.proto`, `dvtm_library.proto`) extraídos y decodificados en todas las muestras (`PanoDewarpParams` + `IMU_attitude_after_fusion` a `1000 Hz`).
- [x] Shaders GLSL de stitching/esfera (`195` de `stitch_with_sym.dll` + `59` de `mtmd_panorama.dll`) extraídos.
- [x] Editor Rust completo con **backend GPU seleccionable (`Auto`, `CUDA` PTX vía `nvcuda.dll`, `wgpu` Vulkan, `CPU` Rayon)** (`ADR-004`, `ADR-005`, `ADR-008`), paridad verificada en `NVIDIA RTX A1000`.
- [x] Controles de costura en tiempo real (`tangent_coeff` Brown `p1,p2`, máscara `occlusion_pt` de 14 puntos, suavizado angular) + estabilización IMU (`Off`/`Smooth`/`Horizon`/`Direction`) + seguimiento de sujeto + keyframes.
- [x] Exportación MP4 acelerada por GPU (Reencuadre plano y **Esfera 360° equirectangular con `st3d`/`sv3d`**) con selector `H.264`/`HEVC` CPU o `NVENC`.
- [ ] Validación visual pixel-a-pixel frente a un export sin estabilizar de DJI Studio y mezcla multibanda / compensación `YCrCb` de costura.

## Progreso reciente
- **2026-12-11**:
  - Implementado sistema de cómputo dual GPU en [backend.rs](../../app/src/backend.rs), [wgpu_gpu.rs](../../app/src/backend/wgpu_gpu.rs) y [cuda.rs](../../app/src/backend/cuda.rs) (PTX dinámico sobre `nvcuda.dll` sin requerir `nvcc`, y shader WGSL en `wgpu` Vulkan), verificado contra CPU con diferencia máxima `<= 2` LSB en perspectiva, tiny-planet y equirectangular.
  - Ampliado [osv.rs](../../app/src/osv.rs) y [projection.rs](../../app/src/projection.rs) para extraer y aplicar `tangent_coeff` (`p`) y el polígono `occlusion_pt_x/y` (incluyendo reescalado en modo 6K `3000×3000`).
  - Ampliado [export.rs](../../app/src/export.rs), [viewer.rs](../../app/src/viewer.rs) y [workspace.rs](../../app/src/viewer/workspace.rs) con selector de backend GPU, controles de costura, códecs `H.264`/`HEVC` (`libx264`/`libx265`/`h264_nvenc`/`hevc_nvenc`) y exportación 360° con inyección de átomos `st3d` + `sv3d` (`svhd`/`proj`/`equi`) y ajuste de `stco`/`co64`.
  - Consolidado [osv-container-spec.md](../spec/osv-container-spec.md) y registrado `ADR-008` en [DECISIONS.md](DECISIONS.md).

  - Verificadas las **10 pruebas** de `app/` (`4` unitarias + `6` de integración reales sobre `OSV-001` y `OSV-002` en `D:\DCIM\CAM_001\`): audio seek, apertura 6K `3000×3000`, seek continuo + gravedad IMU, reloj de reproducción CPAL, exportación reencuadrada y exportación **360° equirectangular con `st3d`/`sv3d`**.
  - Añadida detección automática en tiempo de ejecución (`nvenc_h264_supported()`) en [export.rs](../../app/src/export.rs) para `ExportCodec::Auto`: en el driver NVIDIA `596.71` (NVENC API `13.0` frente a `13.1` requerido por el `ffmpeg.exe` incluido), `Auto` hace fallback transparente a `libx264` mientras mantiene el cómputo de proyección en **CUDA**.

## Próximos pasos inmediatos
1. **Validación visual interactiva**: abrir `app\target\release\reversedji.exe` con `OSV-001` / `OSV-002` para inspeccionar `Corrección tangencial`, `Máscara de oclusión` y comparar un clip exportado con DJI Studio.
2. **Color D-Log M / compensación de costura**: añadir LUT / transformación de color D-Log M -> Rec.709 / HDR y compensación de ganancia `YCrCb` en la banda de costura (usando los shaders extraídos de `mtmd_panorama.dll` y `stitch_with_sym.dll`).
3. **Commit en Git local**: guardar los cambios pendientes del workspace desde tu terminal (`git add . ; git commit`), ya que el sandbox bloquea `.git/index.lock`.

## Bloqueos / Dependencias actuales
- El `ffmpeg.exe` incluido requiere driver NVIDIA `>= 610.00` (NVENC API `13.1`) para `h264_nvenc`; el modo `Auto` lo detecta y usa `libx264` sin fallar.
- Los exports de malla de `dual_fisheye_video_eis_win.dll` apuntan a RVAs en sección `.text` de tamaño en disco cero (ofuscación/VMP). Sigue pendiente una referencia geométrica exportada por DJI Studio.
