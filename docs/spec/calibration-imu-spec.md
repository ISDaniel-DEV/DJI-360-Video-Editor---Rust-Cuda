# Especificación de Calibración, IMU y Proyección (`calibration-imu-spec`)

> **Estado**: Borrador inicial (pendiente de verificación)
> **Fuente de evidencia**: `docs/reverse/stitching-projection/`

## 1. Modelo de cámara y calibración dual-fisheye
- **Modelo de lente**: `[PENDIENTE]` (equidistante, Kannala-Brandt, racional/polinomial, LUT explícita, etc.)
- **Parámetros intrínsecos por lente**: centro óptico `(cx, cy)`, radio útil, coeficientes de distorsión.
- **Parámetros extrínsecos**: matriz de rotación/traslación entre lente frontal y trasera.

## 2. Formato de telemetría IMU / Giroscopio
- **Frecuencia de muestreo**: `[PENDIENTE]` Hz
- **Estructura de paquete por muestra**: `[PENDIENTE]` (timestamp, gyro XYZ, accel XYZ, cuaternión si existe)
- **Sistema de coordenadas y ejes**: relación entre ejes del sensor IMU y ejes de la cámara 360°.
- **Sincronización con video**: offset temporal y compensación de rolling shutter (si aplica).

## 3. Transformación a Equirectangular y Reframe
- `[PENDIENTE]`
