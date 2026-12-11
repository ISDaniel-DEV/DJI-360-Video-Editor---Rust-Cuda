# Especificación del Contenedor `.osv` (`osv-container-spec`)

> **Estado**: Borrador inicial (sin muestras verificadas aún)
> **Fuente de evidencia**: Pendiente de análisis en `docs/reverse/format-osv/`

Este documento será la **fuente de verdad** del formato binario y estructural de los archivos `.osv` una vez verificado con muestras reales.

## 1. Resumen del contenedor
- **Tipo base**: `[PENDIENTE]` (p. ej. ISOBMFF / MP4)
- **Compatibilidad `ftyp`**: `[PENDIENTE]`

## 2. Mapa de pistas (`trak`)
| ID / Índice | Tipo | Códec / FourCC | Resolución / Frecuencia | Descripción | Estado |
|---|---|---|---|---|---|
| - | Video (Lente A / Dual?) | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` |
| - | Video (Lente B / LRV?) | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` |
| - | Audio | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` |
| - | Metadata / IMU | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` | `[PENDIENTE]` |

## 3. Átomos / Cajas propietarias DJI
Documentar aquí cada caja no estándar (`FourCC`, ruta en el árbol `moov/...`, endianness, versión, layout de bytes).

## 4. Reglas para implementar el demuxer/parser en `app/`
- `[PENDIENTE]`
