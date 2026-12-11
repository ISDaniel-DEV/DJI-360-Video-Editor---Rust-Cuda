# Proyección `lens_model = 8.0` y costura

## [VERIFICADO] Calibración disponible y primera proyección de OSV-001

La ejecución de [verify_osv_batch.py](../../../research/scripts/verify_osv_batch.py) sobre `OSV-001` a `OSV-008` confirmó `lens_model = 8.0`, 24 perfiles por archivo e IMU a 1000 Hz. En `OSV-001`, [decode_osv_proto.py](../../../research/scripts/decode_osv_proto.py) extrajo `native_refine_master` y `native_refine_slave` de la primera muestra de la pista `djmd` (primer `CAM meta`, cuarto `trak`). Los campos de `DewarpParams` incluyen `p` (20), `lens_model` (24), `tangent_coeff` (27) y `cam_extri_q` (28). En ambos perfiles, `p` y `tangent_coeff` tienen el mismo par de coeficientes (master ≈ [0.000873, 0.000669], slave ≈ [0.000050, 0.000766]).

[project_osv_frame.py](../../../research/scripts/project_osv_frame.py) decodifica un fotograma RGB de cada pista HEVC y genera una vista equirectangular de 1536 × 768. Para un rayo en coordenadas del rig (+X derecha, +Y delante, +Z arriba), el modelo de referencia usado en la prueba es:

```text
(x, y, z) = R(normalize(cam_extri_q)) · d_rig     q en orden (w, x, y, z)
s = hypot(x, y)
θ = atan2(s, z)
r = θ · (1 + k1·θ² + k2·θ⁴ + k3·θ⁶ + k4·θ⁸ + k5·θ¹⁰)
u = cx + fx · r · x/s
v = cy + fy · r · y/s
```

En el eje óptico anterior se toma `(u,v) = (cx,cy)`. El rayo se proyecta en una imagen con +X a la derecha y +Y hacia abajo. La rotación directa manda aproximadamente +Y a +Z de lente en master y −Y a +Z de lente en slave. La transpuesta invierte el eje de master y hace que las dos lentes miren aproximadamente al mismo hemisferio. Fuente externa del modelo angular y los ejes: [OpenOSV, convenciones geométricas](https://github.com/Kemerd/OpenOSV/blob/main/docs/GEOMETRY.md).

Gyroflow documenta `0:v:1` como pista master de la Osmo 360 original y usa el campo `p` para aplicar Brown después del polinomio angular. El PoC permite probar los dos órdenes con `--master-track`. Para la variante Brown, si `a = r·x/s` y `b = r·y/s`, se añaden `2p1·a·b + p2·(r²+2a²)` a `a` y `p1·(r²+2b²) + 2p2·a·b` a `b`, antes de aplicar focal y centro. Esta referencia externa proporciona una fórmula concreta para contrastar con DJI Studio. [Gyroflow telemetry-parser, geometría DJI](https://github.com/AdrianEddy/telemetry-parser/blob/master/src/dji/rig.rs#L109) · [Modelo angular con tangencial](https://github.com/AdrianEddy/telemetry-parser/blob/master/src/dji/rig.rs#L348)

La panorámica resultante tiene cobertura del 100 % según las máscaras angulares del prototipo y muestra desdoblamiento en la costura, visible en el techo en torno a los 2 s. Esta cobertura incluye el soporte y cualquier obstrucción capturada por las lentes. La mezcla de diagnóstico es un *smoothstep* de 4° antes del límite de 97.59° por lente y una media ponderada en RGB8. El prototipo usa el perfil `native_refine` y muestreo bilineal. La máscara de oclusión, el movimiento relativo y la compensación de color quedan pendientes.

| Tiempo solicitado | KB5, q directo | KB4, q directo | KB5, q transpuesto | KB5, q directo y tangencial Brown |
|---|---:|---:|---:|---:|
| 0 s | 0.5314 | 0.0005 | −0.0032 | 0.3131 |
| 2 s | 0.4580 | −0.0054 | 0.0010 | 0.2980 |
| 7 s | −0.0166 | 0.0060 | −0.0004 | 0.0143 |
| 14 s | 0.0895 | −0.0052 | −0.0004 | 0.5320 |

La tabla usa `0:v:1` como master. Al intercambiar las pistas, KB5 con q directo baja de 0.5314 a 0.0341 a 0 s, de 0.4580 a 0.1108 a 2 s y de 0.0895 a −0.0318 a 14 s. A 7 s las dos asignaciones quedan cerca de cero.

La métrica es correlación normalizada de gradientes horizontales de luma, en la cobertura común de cada candidato por encima de 0.15 de peso y en los dos tercios superiores de la salida. Los candidatos con q directo comparan 140 445 posiciones. La transpuesta compara 461 111, por lo que su valor usa otra región. Los fotogramas de 0 s y 2 s respaldan KB5 con q directo como punto de partida. Brown empeora el valor en ambos y lo mejora con claridad a 14 s. Los ensayos de una sola escena y la falta de una referencia de proyección por lente de DJI dejan abierta la comprobación de la ecuación tangencial.

Para repetir, se requiere Python con NumPy y Pillow, los esquemas locales en `research/dumps/proto_*` y un ejecutable FFmpeg con HEVC. Desde la raíz:

```powershell
python research/scripts/project_osv_frame.py 'D:\DCIM\CAM_001\CAM_20260725182409_0033_D.OSV' research/dumps/osv-001-equirect.png --ffmpeg ffmpeg --time 2
```

El experimento exige que las dimensiones de los dos frames coincidan con el perfil de calibración. OpenOSV documenta un recorte y reescalado específicos para pistas de 3000 px. La conversión de coordenadas para ese modo queda pendiente de prueba local.

## [VERIFICADO] Mezcla por bandas en los shaders de APP-001

La inspección de `stitch_with_sym.dll` y `mtmd_panorama.dll` de DJI Studio Windows 1.0.0.25947 permite describir tres operaciones. Los offsets son de archivo y se comprobaron en las DLL locales.

- **Deformación de la tira** (`stitch_with_sym.dll` en `0x28f5b0` y `0x290980`). Para una fila `y` de una tira de altura `H`, el flujo izquierda→derecha `f` desplaza la lectura izquierda en dirección `−f·y/(H−1)` y la derecha en dirección `+f·(1−y/(H−1))`. La componente vertical se limita con `flow_thre` por columna. El shader a `0x293350` calcula ese límite a partir de las máscaras alfa y lo lleva a cero con menos de 20 filas de solapamiento.
- **Mezcla por frecuencia** (`stitch_with_sym.dll` en `0x23f0a0`, con variantes en `0x23fe80`, `0x240960` y `0x241f40`). La banda baja es un filtrado gaussiano y la alta es el residuo respecto de la entrada. Para cada columna se toma el intervalo de solapamiento de `mask_r` y `mask_l`. Se centran dos rampas lineales dentro de ese intervalo, con máximos independientes `low_max_width` y `band_step`. Se mezclan las bajas y altas con sus rampas respectivas y se suman, ponderando la alta por `high_enhance_ratio`.
- **Composición del panorama** (`mtmd_panorama.dll` en `0x0fd5f0`). El shader elige `tex0` o `tex1` fuera del intervalo centrado en `tc_02.y = 0.5` y lee la tira precompuesta `tex2` dentro de ese intervalo. La variante analizada incluye compensación YCrCb opcional cerca de ambas orillas de la tira. `stitch_width` y los parámetros de las bandas se suministran en tiempo de ejecución.

El enfoque de OpenOSV documenta el suavizado angular para cobertura de cada lente y también ofrece una costura adaptativa y mezcla de dos bandas. Los anchos angulares de esa implementación serían parámetros de referencia para ReverseDJI. Los uniformes efectivos de DJI Studio para `OSV-001` siguen pendientes. [Geometría de OpenOSV](https://github.com/Kemerd/OpenOSV/blob/main/docs/GEOMETRY.md#field-of-view-and-blending) · [Historial de su costura adaptativa](https://github.com/Kemerd/OpenOSV/blob/main/CHANGELOG.md)

## [PENDIENTE] Rutina de malla de DJI y comparación píxel a píxel

En `dual_fisheye_video_eis_win.dll` de APP-001, el export `EisGetCpuMeshForPanoCameraMaster` que escribe a un buffer apunta al RVA `0x1636` y el equivalente *slave* a `0x1037`. Las entradas FTheta equivalentes apuntan a `0x12cb` y `0x132f`. Los cuatro RVAs caen en una sección `.text` con tamaño virtual `0x2d1ed` y tamaño de datos en disco cero. El PE también contiene secciones `.vmp0`, `.vmp1` y `.vmp2`. La tabla de exports localiza los puntos de entrada virtuales, pero el archivo no proporciona instrucciones en esos RVAs que permitan leer directamente la fórmula.

Queda contrastar una malla o una referencia exportada en DJI Studio, con estabilización desactivada, contra la proyección por lente del PoC. Medir el error en regiones estáticas alejadas del rig ayudaría a distinguir los efectos de la calibración tangencial, el paralaje y el movimiento de costura. La prueba necesita repetir el diagnóstico con el polígono de oclusión y medir desplazamientos de rasgos en píxeles.

## [VERIFICADO] Visor Rust sobre el primer fotograma de OSV-001

El [visor de escritorio](../../../app/README.md) abrió `OSV-001` y mostró una vista en perspectiva del primer fotograma. El lector Rust localizó la primera muestra del primer `djmd` y FFmpeg decodificó `0:v:1` como master y `0:v:0` como slave. La entrada de ratón permitió cambiar el punto de vista y el campo de visión sobre la imagen real. La costura en pantalla usa el mismo modelo radial y el límite angular del prototipo Python. La validación queda acotada al modo con dimensiones de pista iguales a las de calibración.
