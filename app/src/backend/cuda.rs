use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    mem::size_of,
    ptr,
};

use anyhow::{Context, Result, ensure};
#[cfg(test)]
use image::RgbImage;
use libloading::Library;

use crate::{backend::rgb_to_packed_u32, osv::VideoFrame, projection::GpuParams};

type CuResult = c_int;
type CuDevice = c_int;
type CuContext = *mut c_void;
type CuModule = *mut c_void;
type CuFunction = *mut c_void;
type CuDevicePtr = u64;

const CUDA_SUCCESS: CuResult = 0;

struct CudaApi {
    _lib: Library,
    cu_init: unsafe extern "C" fn(c_uint) -> CuResult,
    cu_device_get_count: unsafe extern "C" fn(*mut c_int) -> CuResult,
    cu_device_get: unsafe extern "C" fn(*mut CuDevice, c_int) -> CuResult,
    cu_device_get_name: unsafe extern "C" fn(*mut c_char, c_int, CuDevice) -> CuResult,
    cu_ctx_create: unsafe extern "C" fn(*mut CuContext, c_uint, CuDevice) -> CuResult,
    cu_ctx_destroy: unsafe extern "C" fn(CuContext) -> CuResult,
    cu_ctx_set_current: unsafe extern "C" fn(CuContext) -> CuResult,
    cu_ctx_synchronize: unsafe extern "C" fn() -> CuResult,
    cu_module_load_data_ex: unsafe extern "C" fn(
        *mut CuModule,
        *const c_void,
        c_uint,
        *mut c_uint,
        *mut *mut c_void,
    ) -> CuResult,
    cu_module_unload: unsafe extern "C" fn(CuModule) -> CuResult,
    cu_module_get_function:
        unsafe extern "C" fn(*mut CuFunction, CuModule, *const c_char) -> CuResult,
    cu_mem_alloc: unsafe extern "C" fn(*mut CuDevicePtr, usize) -> CuResult,
    cu_mem_free: unsafe extern "C" fn(CuDevicePtr) -> CuResult,
    cu_mem_alloc_host: unsafe extern "C" fn(*mut *mut c_void, usize) -> CuResult,
    cu_mem_free_host: unsafe extern "C" fn(*mut c_void) -> CuResult,
    cu_memcpy_htod: unsafe extern "C" fn(CuDevicePtr, *const c_void, usize) -> CuResult,
    cu_memcpy_dtoh: unsafe extern "C" fn(*mut c_void, CuDevicePtr, usize) -> CuResult,
    cu_launch_kernel: unsafe extern "C" fn(
        CuFunction,
        c_uint,
        c_uint,
        c_uint,
        c_uint,
        c_uint,
        c_uint,
        c_uint,
        *mut c_void,
        *mut *mut c_void,
        *mut *mut c_void,
    ) -> CuResult,
}

impl CudaApi {
    unsafe fn load() -> Result<Self> {
        let lib_name = if cfg!(windows) {
            "nvcuda.dll"
        } else {
            "libcuda.so.1"
        };
        let lib = unsafe { Library::new(lib_name) }
            .with_context(|| format!("No se pudo cargar {lib_name}"))?;

        macro_rules! sym {
            ($name:literal) => {
                *unsafe { lib.get($name) }
                    .with_context(|| format!("Falta símbolo CUDA {:?}", $name))?
            };
        }

        Ok(Self {
            cu_init: sym!(b"cuInit\0"),
            cu_device_get_count: sym!(b"cuDeviceGetCount\0"),
            cu_device_get: sym!(b"cuDeviceGet\0"),
            cu_device_get_name: sym!(b"cuDeviceGetName\0"),
            cu_ctx_create: sym!(b"cuCtxCreate_v2\0"),
            cu_ctx_destroy: sym!(b"cuCtxDestroy_v2\0"),
            cu_ctx_set_current: sym!(b"cuCtxSetCurrent\0"),
            cu_ctx_synchronize: sym!(b"cuCtxSynchronize\0"),
            cu_module_load_data_ex: sym!(b"cuModuleLoadDataEx\0"),
            cu_module_unload: sym!(b"cuModuleUnload\0"),
            cu_module_get_function: sym!(b"cuModuleGetFunction\0"),
            cu_mem_alloc: sym!(b"cuMemAlloc_v2\0"),
            cu_mem_free: sym!(b"cuMemFree_v2\0"),
            cu_mem_alloc_host: sym!(b"cuMemAllocHost_v2\0"),
            cu_mem_free_host: sym!(b"cuMemFreeHost\0"),
            cu_memcpy_htod: sym!(b"cuMemcpyHtoD_v2\0"),
            cu_memcpy_dtoh: sym!(b"cuMemcpyDtoH_v2\0"),
            cu_launch_kernel: sym!(b"cuLaunchKernel\0"),
            _lib: lib,
        })
    }
}

fn check_cu(code: CuResult, op: &str) -> Result<()> {
    ensure!(code == CUDA_SUCCESS, "Error CUDA en {op} (código {code})");
    Ok(())
}

// PTX 7.5 (sm_52+) implementing the exact dual-fisheye projection math from projection.rs.
const OSV_PROJECT_PTX: &[u8] = b"\
.version 7.5
.target sm_52
.address_size 64

// atan(x) on [0, 1], max error ~3.78e-8
.func (.reg .f32 res) atan_unit(.reg .f32 x) {
    .reg .f32 x2, p;
    mul.f32 x2, x, x;
    mov.f32 p, 0fbb84d7e7;
    fma.rn.f32 p, p, x2, 0f3cb31652;
    fma.rn.f32 p, p, x2, 0fbd6501c4;
    fma.rn.f32 p, p, x2, 0f3dc577df;
    fma.rn.f32 p, p, x2, 0fbe0e6c63;
    fma.rn.f32 p, p, x2, 0f3e4c40a6;
    fma.rn.f32 p, p, x2, 0fbeaaa61c;
    fma.rn.f32 p, p, x2, 0f3f7ffff5;
    mul.f32 res, x, p;
    ret;
}

.func (.reg .f32 res) atan_full(.reg .f32 x) {
    .reg .pred p_neg, p_gt1;
    .reg .f32 ax, inv, a, sgn;
    abs.f32 ax, x;
    setp.gt.f32 p_gt1, ax, 0f3f800000;
    @p_gt1 rcp.approx.f32 inv, ax;
    @!p_gt1 mov.f32 inv, ax;
    call.uni (a), atan_unit, (inv);
    @p_gt1 sub.f32 a, 0f3fc90fdb, a;
    setp.lt.f32 p_neg, x, 0f00000000;
    selp.f32 sgn, 0fbf800000, 0f3f800000, p_neg;
    mul.f32 res, a, sgn;
    ret;
}

.func (.reg .f32 res) atan2_f32(.reg .f32 y, .reg .f32 x) {
    .reg .pred p_x0, p_xlt0, p_y0, p_ylt0;
    .reg .f32 q, a, adj;
    setp.eq.f32 p_x0, x, 0f00000000;
    @p_x0 bra X_ZERO;
    div.approx.f32 q, y, x;
    call.uni (a), atan_full, (q);
    setp.lt.f32 p_xlt0, x, 0f00000000;
    @!p_xlt0 mov.f32 res, a;
    @!p_xlt0 ret;
    setp.lt.f32 p_ylt0, y, 0f00000000;
    selp.f32 adj, 0fc0490fdb, 0f40490fdb, p_ylt0;
    add.f32 res, a, adj;
    ret;
X_ZERO:
    setp.eq.f32 p_y0, y, 0f00000000;
    @p_y0 mov.f32 res, 0f00000000;
    @p_y0 ret;
    setp.lt.f32 p_ylt0, y, 0f00000000;
    selp.f32 res, 0fbfc90fdb, 0f3fc90fdb, p_ylt0;
    ret;
}

.func (.reg .f32 val) read_p010(.reg .u64 src_ptr, .reg .u32 elem_idx) {
    .reg .u64 addr;
    .reg .u32 raw;
    cvt.u64.u32 addr, elem_idx;
    shl.b64 addr, addr, 1;
    add.u64 addr, src_ptr, addr;
    ld.global.u16 raw, [addr];
    shr.b32 raw, raw, 6;
    cvt.rn.f32.u32 val, raw;
    mul.f32 val, val, 0f3e800000;
    ret;
}

.func (.reg .f32 w0, .reg .f32 w1, .reg .f32 w2, .reg .f32 w3) catmull_weights(.reg .f32 t) {
    .reg .f32 t2, t3;
    mul.f32 t2, t, t;
    mul.f32 t3, t2, t;
    // w0 = -0.5*t3 + t2 - 0.5*t
    mul.f32 w0, t3, 0fbf000000;
    add.f32 w0, w0, t2;
    fma.rn.f32 w0, t, 0fbf000000, w0;
    // w1 = 1.5*t3 - 2.5*t2 + 1.0
    mul.f32 w1, t3, 0f3fc00000;
    fma.rn.f32 w1, t2, 0fc0200000, w1;
    add.f32 w1, w1, 0f3f800000;
    // w2 = -1.5*t3 + 2.0*t2 + 0.5*t
    mul.f32 w2, t3, 0fbfc00000;
    fma.rn.f32 w2, t2, 0f40000000, w2;
    fma.rn.f32 w2, t, 0f3f000000, w2;
    // w3 = 0.5*t3 - 0.5*t2
    mul.f32 w3, t3, 0f3f000000;
    fma.rn.f32 w3, t2, 0fbf000000, w3;
    ret;
}

.func (.reg .f32 rval) p010_row_catmull(
    .reg .u64 src_ptr,
    .reg .u32 row_off,
    .reg .u32 xm1,
    .reg .u32 x0,
    .reg .u32 x1,
    .reg .u32 x2,
    .reg .f32 wx0,
    .reg .f32 wx1,
    .reg .f32 wx2,
    .reg .f32 wx3
) {
    .reg .u32 idx;
    .reg .f32 s;
    add.u32 idx, row_off, xm1; call.uni (s), read_p010, (src_ptr, idx); mul.f32 rval, s, wx0;
    add.u32 idx, row_off, x0;  call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 rval, s, wx1, rval;
    add.u32 idx, row_off, x1;  call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 rval, s, wx2, rval;
    add.u32 idx, row_off, x2;  call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 rval, s, wx3, rval;
    ret;
}

.func (.reg .f32 r_out, .reg .f32 g_out, .reg .f32 b_out) sample_p010(
    .reg .u64 src_ptr,
    .reg .f32 u,
    .reg .f32 v,
    .reg .u32 lw,
    .reg .u32 lh,
    .reg .u32 lens_idx
) {
    .reg .pred p_gt0;
    .reg .u32 x, y, max_x, max_y, stride, offset, tmp1;
    .reg .u32 xm1, x0, x1, x2, ym1, y0r, y1r, y2r;
    .reg .u32 cw, ch, cx0, cy0, cx1, cy1, lens_uv_x, uv_base, r0, r1, px0, px1;
    .reg .u32 ly0, ly1, lx0, lx1, idx;
    .reg .f32 fx, fy, dx, dy, wx0, wx1, wx2, wx3, wy0, wy1, wy2, wy3, rv, yf;
    .reg .f32 fcw, fch, cu, cv, fcx, fcy, cdx, cdy, icdx1, icdy1;
    .reg .f32 yl, d, denom, w00, w10, w01, w11, wsum, inv_wsum, s, uf, vf, ys, cb, cr;

    cvt.rzi.u32.f32 x, u;
    cvt.rzi.u32.f32 y, v;
    cvt.rn.f32.u32 fx, x;
    cvt.rn.f32.u32 fy, y;
    sub.f32 dx, u, fx;
    sub.f32 dy, v, fy;

    mul.lo.u32 stride, lw, 2;
    mul.lo.u32 offset, lens_idx, lw;
    sub.u32 max_x, lw, 1;
    sub.u32 max_y, lh, 1;

    setp.gt.u32 p_gt0, x, 0;
    sub.u32 tmp1, x, 1;
    selp.u32 xm1, tmp1, 0, p_gt0;
    add.u32 xm1, xm1, offset;
    add.u32 x0, x, offset;
    add.u32 tmp1, x, 1; min.u32 x1, tmp1, max_x; add.u32 x1, x1, offset;
    add.u32 tmp1, x, 2; min.u32 x2, tmp1, max_x; add.u32 x2, x2, offset;

    setp.gt.u32 p_gt0, y, 0;
    sub.u32 tmp1, y, 1;
    selp.u32 ym1, tmp1, 0, p_gt0;
    mul.lo.u32 ym1, ym1, stride;
    mul.lo.u32 y0r, y, stride;
    add.u32 tmp1, y, 1; min.u32 y1r, tmp1, max_y; mul.lo.u32 y1r, y1r, stride;
    add.u32 tmp1, y, 2; min.u32 y2r, tmp1, max_y; mul.lo.u32 y2r, y2r, stride;

    call.uni (wx0, wx1, wx2, wx3), catmull_weights, (dx);
    call.uni (wy0, wy1, wy2, wy3), catmull_weights, (dy);

    call.uni (rv), p010_row_catmull, (src_ptr, ym1, xm1, x0, x1, x2, wx0, wx1, wx2, wx3);
    mul.f32 yf, rv, wy0;
    call.uni (rv), p010_row_catmull, (src_ptr, y0r, xm1, x0, x1, x2, wx0, wx1, wx2, wx3);
    fma.rn.f32 yf, rv, wy1, yf;
    call.uni (rv), p010_row_catmull, (src_ptr, y1r, xm1, x0, x1, x2, wx0, wx1, wx2, wx3);
    fma.rn.f32 yf, rv, wy2, yf;
    call.uni (rv), p010_row_catmull, (src_ptr, y2r, xm1, x0, x1, x2, wx0, wx1, wx2, wx3);
    fma.rn.f32 yf, rv, wy3, yf;
    max.f32 yf, yf, 0f00000000;
    min.f32 yf, yf, 0f437fc000;

    // Luma-guided 10-bit UV
    shr.b32 cw, lw, 1; max.u32 cw, cw, 1;
    shr.b32 ch, lh, 1; max.u32 ch, ch, 1;
    sub.u32 tmp1, cw, 1; cvt.rn.f32.u32 fcw, tmp1;
    sub.u32 tmp1, ch, 1; cvt.rn.f32.u32 fch, tmp1;
    mul.f32 cu, u, 0f3f000000; max.f32 cu, cu, 0f00000000; min.f32 cu, cu, fcw;
    mul.f32 cv, v, 0f3f000000; max.f32 cv, cv, 0f00000000; min.f32 cv, cv, fch;
    cvt.rzi.u32.f32 cx0, cu; cvt.rzi.u32.f32 cy0, cv;
    cvt.rn.f32.u32 fcx, cx0; cvt.rn.f32.u32 fcy, cy0;
    sub.f32 cdx, cu, fcx; sub.f32 cdy, cv, fcy;
    sub.f32 icdx1, 0f3f800000, cdx; sub.f32 icdy1, 0f3f800000, cdy;
    add.u32 tmp1, cx0, 1; sub.u32 cx1, cw, 1; min.u32 cx1, tmp1, cx1;
    add.u32 tmp1, cy0, 1; sub.u32 cy1, ch, 1; min.u32 cy1, tmp1, cy1;

    shl.b32 tmp1, cy0, 1; min.u32 ly0, tmp1, max_y; mul.lo.u32 ly0, ly0, stride;
    shl.b32 tmp1, cy1, 1; min.u32 ly1, tmp1, max_y; mul.lo.u32 ly1, ly1, stride;
    shl.b32 tmp1, cx0, 1; min.u32 lx0, tmp1, max_x; add.u32 lx0, lx0, offset;
    shl.b32 tmp1, cx1, 1; min.u32 lx1, tmp1, max_x; add.u32 lx1, lx1, offset;

    add.u32 idx, ly0, lx0; call.uni (yl), read_p010, (src_ptr, idx);
    sub.f32 d, yl, yf; mul.f32 d, d, d; fma.rn.f32 denom, d, 0f3b800000, 0f3f800000;
    mul.f32 w00, icdx1, icdy1; div.approx.f32 w00, w00, denom;

    add.u32 idx, ly0, lx1; call.uni (yl), read_p010, (src_ptr, idx);
    sub.f32 d, yl, yf; mul.f32 d, d, d; fma.rn.f32 denom, d, 0f3b800000, 0f3f800000;
    mul.f32 w10, cdx, icdy1; div.approx.f32 w10, w10, denom;

    add.u32 idx, ly1, lx0; call.uni (yl), read_p010, (src_ptr, idx);
    sub.f32 d, yl, yf; mul.f32 d, d, d; fma.rn.f32 denom, d, 0f3b800000, 0f3f800000;
    mul.f32 w01, icdx1, cdy; div.approx.f32 w01, w01, denom;

    add.u32 idx, ly1, lx1; call.uni (yl), read_p010, (src_ptr, idx);
    sub.f32 d, yl, yf; mul.f32 d, d, d; fma.rn.f32 denom, d, 0f3b800000, 0f3f800000;
    mul.f32 w11, cdx, cdy; div.approx.f32 w11, w11, denom;

    add.f32 wsum, w00, w10; add.f32 wsum, wsum, w01; add.f32 wsum, wsum, w11;
    max.f32 wsum, wsum, 0f35800000;
    rcp.approx.f32 inv_wsum, wsum;

    mul.lo.u32 lens_uv_x, lens_idx, cw;
    add.u32 px0, lens_uv_x, cx0; shl.b32 px0, px0, 1;
    add.u32 px1, lens_uv_x, cx1; shl.b32 px1, px1, 1;
    mul.lo.u32 uv_base, stride, lh;
    mad.lo.u32 r0, cy0, stride, uv_base;
    mad.lo.u32 r1, cy1, stride, uv_base;

    add.u32 idx, r0, px0; call.uni (s), read_p010, (src_ptr, idx); mul.f32 uf, s, w00;
    add.u32 idx, r0, px1; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 uf, s, w10, uf;
    add.u32 idx, r1, px0; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 uf, s, w01, uf;
    add.u32 idx, r1, px1; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 uf, s, w11, uf;
    mul.f32 uf, uf, inv_wsum;

    add.u32 idx, r0, px0; add.u32 idx, idx, 1; call.uni (s), read_p010, (src_ptr, idx); mul.f32 vf, s, w00;
    add.u32 idx, r0, px1; add.u32 idx, idx, 1; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 vf, s, w10, vf;
    add.u32 idx, r1, px0; add.u32 idx, idx, 1; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 vf, s, w01, vf;
    add.u32 idx, r1, px1; add.u32 idx, idx, 1; call.uni (s), read_p010, (src_ptr, idx); fma.rn.f32 vf, s, w11, vf;
    mul.f32 vf, vf, inv_wsum;

    // BT.709 limited range -> RGB [0, 255]
    sub.f32 ys, yf, 0f41800000;
    mul.f32 ys, ys, 0f3f950a86;
    sub.f32 cb, uf, 0f43000000;
    sub.f32 cr, vf, 0f43000000;
    fma.rn.f32 r_out, cr, 0f3fe5788a, ys;
    fma.rn.f32 g_out, cb, 0fbe5a5dd7, ys;
    fma.rn.f32 g_out, cr, 0fbf086cbe, g_out;
    fma.rn.f32 b_out, cb, 0f40073197, ys;
    max.f32 r_out, r_out, 0f00000000; min.f32 r_out, r_out, 0f437f0000;
    max.f32 g_out, g_out, 0f00000000; min.f32 g_out, g_out, 0f437f0000;
    max.f32 b_out, b_out, 0f00000000; min.f32 b_out, b_out, 0f437f0000;
    ret;
}

.func (.reg .f32 r_out, .reg .f32 g_out, .reg .f32 b_out) sample_bilinear(
    .reg .u64 src_ptr,
    .reg .u64 params_ptr,
    .reg .f32 u,
    .reg .f32 v,
    .reg .u32 lw,
    .reg .u32 lh,
    .reg .u32 lens_idx
) {
    .reg .pred p_nv12, p_p010;
    .reg .u32 x, y, right, below, stride, offset, x0, tmp1, idx, p00, p10, p01, p11;
    .reg .u32 cw, ch, cx0, cy0, cx1, cy1, lens_uv_x, px0, px1, uv_base, row0, row1;
    .reg .u64 addr;
    .reg .f32 is_nv12, dx, dy, fx, fy, idx1, idy1;
    .reg .f32 fcw, fch, cu, cv, fcx, fcy, cdx, cdy, icdx1, icdy1;
    .reg .f32 c00, c10, c01, c11, top, bot, yf, uf, vf, ys, cb, cr;

    ld.global.f32 is_nv12, [params_ptr + 12];
    setp.gt.f32 p_p010, is_nv12, 0f3fc00000;
    @p_p010 bra CALL_P010;

    cvt.rzi.u32.f32 x, u;
    cvt.rzi.u32.f32 y, v;
    cvt.rn.f32.u32 fx, x;
    cvt.rn.f32.u32 fy, y;
    sub.f32 dx, u, fx;
    sub.f32 dy, v, fy;
    sub.f32 idx1, 0f3f800000, dx;
    sub.f32 idy1, 0f3f800000, dy;

    mul.lo.u32 stride, lw, 2;
    mul.lo.u32 offset, lens_idx, lw;
    add.u32 tmp1, x, 1;
    sub.u32 right, lw, 1;
    min.u32 right, tmp1, right;
    add.u32 right, right, offset;

    add.u32 tmp1, y, 1;
    sub.u32 below, lh, 1;
    min.u32 below, tmp1, below;
    add.u32 x0, x, offset;

    setp.gt.f32 p_nv12, is_nv12, 0f3f000000;
    @!p_nv12 bra SAMPLE_RGB;

    // NV12 Y plane (4 bilinear u8 loads)
    mad.lo.u32 idx, y, stride, x0;
    cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u8 p00, [addr];
    mad.lo.u32 idx, y, stride, right;
    cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u8 p10, [addr];
    mad.lo.u32 idx, below, stride, x0;
    cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u8 p01, [addr];
    mad.lo.u32 idx, below, stride, right;
    cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u8 p11, [addr];

    cvt.rn.f32.u32 c00, p00; cvt.rn.f32.u32 c10, p10; cvt.rn.f32.u32 c01, p01; cvt.rn.f32.u32 c11, p11;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 yf, top, idy1; fma.rn.f32 yf, bot, dy, yf;

    // NV12 UV plane (interleaved [U, V], bilinear)
    shr.b32 cw, lw, 1; max.u32 cw, cw, 1;
    shr.b32 ch, lh, 1; max.u32 ch, ch, 1;
    sub.u32 tmp1, cw, 1; cvt.rn.f32.u32 fcw, tmp1;
    sub.u32 tmp1, ch, 1; cvt.rn.f32.u32 fch, tmp1;
    mul.f32 cu, u, 0f3f000000; max.f32 cu, cu, 0f00000000; min.f32 cu, cu, fcw;
    mul.f32 cv, v, 0f3f000000; max.f32 cv, cv, 0f00000000; min.f32 cv, cv, fch;
    cvt.rzi.u32.f32 cx0, cu; cvt.rzi.u32.f32 cy0, cv;
    cvt.rn.f32.u32 fcx, cx0; cvt.rn.f32.u32 fcy, cy0;
    sub.f32 cdx, cu, fcx; sub.f32 cdy, cv, fcy;
    sub.f32 icdx1, 0f3f800000, cdx; sub.f32 icdy1, 0f3f800000, cdy;
    add.u32 tmp1, cx0, 1; sub.u32 cx1, cw, 1; min.u32 cx1, tmp1, cx1;
    add.u32 tmp1, cy0, 1; sub.u32 cy1, ch, 1; min.u32 cy1, tmp1, cy1;
    mul.lo.u32 lens_uv_x, lens_idx, cw;
    add.u32 px0, lens_uv_x, cx0; shl.b32 px0, px0, 1;
    add.u32 px1, lens_uv_x, cx1; shl.b32 px1, px1, 1;
    mul.lo.u32 uv_base, stride, lh;
    mad.lo.u32 row0, cy0, stride, uv_base;
    mad.lo.u32 row1, cy1, stride, uv_base;

    add.u32 idx, row0, px0; cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u16 p00, [addr];
    add.u32 idx, row0, px1; cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u16 p10, [addr];
    add.u32 idx, row1, px0; cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u16 p01, [addr];
    add.u32 idx, row1, px1; cvt.u64.u32 addr, idx; add.u64 addr, src_ptr, addr; ld.global.u16 p11, [addr];

    // U (Cb)
    and.b32 tmp1, p00, 255; cvt.rn.f32.u32 c00, tmp1;
    and.b32 tmp1, p10, 255; cvt.rn.f32.u32 c10, tmp1;
    and.b32 tmp1, p01, 255; cvt.rn.f32.u32 c01, tmp1;
    and.b32 tmp1, p11, 255; cvt.rn.f32.u32 c11, tmp1;
    mul.f32 top, c00, icdx1; fma.rn.f32 top, c10, cdx, top;
    mul.f32 bot, c01, icdx1; fma.rn.f32 bot, c11, cdx, bot;
    mul.f32 uf, top, icdy1; fma.rn.f32 uf, bot, cdy, uf;

    // V (Cr)
    shr.b32 tmp1, p00, 8; cvt.rn.f32.u32 c00, tmp1;
    shr.b32 tmp1, p10, 8; cvt.rn.f32.u32 c10, tmp1;
    shr.b32 tmp1, p01, 8; cvt.rn.f32.u32 c01, tmp1;
    shr.b32 tmp1, p11, 8; cvt.rn.f32.u32 c11, tmp1;
    mul.f32 top, c00, icdx1; fma.rn.f32 top, c10, cdx, top;
    mul.f32 bot, c01, icdx1; fma.rn.f32 bot, c11, cdx, bot;
    mul.f32 vf, top, icdy1; fma.rn.f32 vf, bot, cdy, vf;

    // BT.709 limited range -> RGB
    sub.f32 ys, yf, 0f41800000;
    mul.f32 ys, ys, 0f3f950a86;
    sub.f32 cb, uf, 0f43000000;
    sub.f32 cr, vf, 0f43000000;
    fma.rn.f32 r_out, cr, 0f3fe5788a, ys;
    fma.rn.f32 g_out, cb, 0fbe5a5dd7, ys;
    fma.rn.f32 g_out, cr, 0fbf086cbe, g_out;
    fma.rn.f32 b_out, cb, 0f40073197, ys;
    max.f32 r_out, r_out, 0f00000000; min.f32 r_out, r_out, 0f437f0000;
    max.f32 g_out, g_out, 0f00000000; min.f32 g_out, g_out, 0f437f0000;
    max.f32 b_out, b_out, 0f00000000; min.f32 b_out, b_out, 0f437f0000;
    ret;

CALL_P010:
    call.uni (r_out, g_out, b_out), sample_p010, (src_ptr, u, v, lw, lh, lens_idx);
    ret;

SAMPLE_RGB:
    mad.lo.u32 idx, y, stride, x0;
    cvt.u64.u32 addr, idx;
    shl.b64 addr, addr, 2;
    add.u64 addr, src_ptr, addr;
    ld.global.u32 p00, [addr];

    mad.lo.u32 idx, y, stride, right;
    cvt.u64.u32 addr, idx;
    shl.b64 addr, addr, 2;
    add.u64 addr, src_ptr, addr;
    ld.global.u32 p10, [addr];

    mad.lo.u32 idx, below, stride, x0;
    cvt.u64.u32 addr, idx;
    shl.b64 addr, addr, 2;
    add.u64 addr, src_ptr, addr;
    ld.global.u32 p01, [addr];

    mad.lo.u32 idx, below, stride, right;
    cvt.u64.u32 addr, idx;
    shl.b64 addr, addr, 2;
    add.u64 addr, src_ptr, addr;
    ld.global.u32 p11, [addr];

    // Red
    and.b32 tmp1, p00, 255; cvt.rn.f32.u32 c00, tmp1;
    and.b32 tmp1, p10, 255; cvt.rn.f32.u32 c10, tmp1;
    and.b32 tmp1, p01, 255; cvt.rn.f32.u32 c01, tmp1;
    and.b32 tmp1, p11, 255; cvt.rn.f32.u32 c11, tmp1;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 r_out, top, idy1; fma.rn.f32 r_out, bot, dy, r_out;

    // Green
    shr.b32 tmp1, p00, 8; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c00, tmp1;
    shr.b32 tmp1, p10, 8; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c10, tmp1;
    shr.b32 tmp1, p01, 8; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c01, tmp1;
    shr.b32 tmp1, p11, 8; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c11, tmp1;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 g_out, top, idy1; fma.rn.f32 g_out, bot, dy, g_out;

    // Blue
    shr.b32 tmp1, p00, 16; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c00, tmp1;
    shr.b32 tmp1, p10, 16; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c10, tmp1;
    shr.b32 tmp1, p01, 16; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c01, tmp1;
    shr.b32 tmp1, p11, 16; and.b32 tmp1, tmp1, 255; cvt.rn.f32.u32 c11, tmp1;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 b_out, top, idy1; fma.rn.f32 b_out, bot, dy, b_out;
    ret;
}

.func (.reg .f32 out_u, .reg .f32 out_v, .reg .f32 out_w, .reg .f32 out_th) project_lens(
    .reg .u64 lens_ptr,
    .reg .u64 params_ptr,
    .reg .f32 rx,
    .reg .f32 ry,
    .reg .f32 rz,
    .reg .u32 occ_count
) {
    .reg .f32 m00, m01, m02, m10, m11, m12, m20, m21, m22;
    .reg .f32 lz, lx, ly, cos_lim, lim_rad, rho, theta, t2;
    .reg .f32 k1, k2, k3, k4, k5, p1, p2, r, factor, a, b, r2, ab2, da, db;
    .reg .f32 fx, fy, cx, cy, u, v, max_x, max_y, t, t_tmp, occ_w;
    .reg .u32 lw, lh, use_tan, use_occ, i_idx, j_idx, inside;
    .reg .u64 occ_addr;
    .reg .f32 xi, yi, xj, yj, num, den, x_int;
    .reg .pred p_out, p_rho, p_tan, p_occ, p_loop, p_cond1, p_cond2, p_toggle;

    mov.f32 out_u, 0f00000000;
    mov.f32 out_v, 0f00000000;
    mov.f32 out_w, 0f00000000;
    mov.f32 out_th, 0f00000000;

    ld.global.f32 cos_lim, [params_ptr + 80];
    ld.global.f32 m20, [lens_ptr + 80];
    ld.global.f32 m21, [lens_ptr + 84];
    ld.global.f32 m22, [lens_ptr + 88];
    mul.f32 lz, m20, rx;
    fma.rn.f32 lz, m21, ry, lz;
    fma.rn.f32 lz, m22, rz, lz;
    setp.le.f32 p_out, lz, cos_lim;
    @p_out ret;

    ld.global.f32 m00, [lens_ptr + 48];
    ld.global.f32 m01, [lens_ptr + 52];
    ld.global.f32 m02, [lens_ptr + 56];
    mul.f32 lx, m00, rx;
    fma.rn.f32 lx, m01, ry, lx;
    fma.rn.f32 lx, m02, rz, lx;

    ld.global.f32 m10, [lens_ptr + 64];
    ld.global.f32 m11, [lens_ptr + 68];
    ld.global.f32 m12, [lens_ptr + 72];
    mul.f32 ly, m10, rx;
    fma.rn.f32 ly, m11, ry, ly;
    fma.rn.f32 ly, m12, rz, ly;

    mul.f32 rho, lx, lx;
    fma.rn.f32 rho, ly, ly, rho;
    sqrt.approx.f32 rho, rho;

    call.uni (theta), atan2_f32, (rho, lz);
    mul.f32 t2, theta, theta;

    ld.global.f32 k1, [lens_ptr + 16];
    ld.global.f32 k2, [lens_ptr + 20];
    ld.global.f32 k3, [lens_ptr + 24];
    ld.global.f32 k4, [lens_ptr + 28];
    ld.global.f32 k5, [lens_ptr + 32];

    fma.rn.f32 r, k5, t2, k4;
    fma.rn.f32 r, r, t2, k3;
    fma.rn.f32 r, r, t2, k2;
    fma.rn.f32 r, r, t2, k1;
    fma.rn.f32 r, r, t2, 0f3f800000;
    mul.f32 r, theta, r;

    setp.gt.f32 p_rho, rho, 0f322bcc77;
    @p_rho div.approx.f32 factor, r, rho;
    @!p_rho mov.f32 factor, 0f00000000;

    mul.f32 a, lx, factor;
    mul.f32 b, ly, factor;

    ld.global.u32 use_tan, [params_ptr + 96];
    setp.ne.u32 p_tan, use_tan, 0;
    @!p_tan bra SKIP_TAN;
    ld.global.f32 p1, [lens_ptr + 36];
    ld.global.f32 p2, [lens_ptr + 40];
    mul.f32 r2, a, a;
    fma.rn.f32 r2, b, b, r2;
    mul.f32 ab2, a, b;
    mul.f32 ab2, ab2, 0f40000000;
    mul.f32 da, a, a;
    fma.rn.f32 da, 0f40000000, da, r2;
    mul.f32 da, p2, da;
    fma.rn.f32 da, p1, ab2, da;
    mul.f32 db, b, b;
    fma.rn.f32 db, 0f40000000, db, r2;
    mul.f32 db, p1, db;
    fma.rn.f32 db, p2, ab2, db;
    add.f32 a, a, da;
    add.f32 b, b, db;
SKIP_TAN:

    ld.global.f32 fx, [lens_ptr + 0];
    ld.global.f32 fy, [lens_ptr + 4];
    ld.global.f32 cx, [lens_ptr + 8];
    ld.global.f32 cy, [lens_ptr + 12];
    fma.rn.f32 u, fx, a, cx;
    fma.rn.f32 v, fy, b, cy;

    ld.global.u32 lw, [params_ptr + 72];
    ld.global.u32 lh, [params_ptr + 76];
    sub.u32 lw, lw, 1;
    sub.u32 lh, lh, 1;
    cvt.rn.f32.u32 max_x, lw;
    cvt.rn.f32.u32 max_y, lh;

    setp.lt.f32 p_out, u, 0f00000000;
    @p_out ret;
    setp.gt.f32 p_out, u, max_x;
    @p_out ret;
    setp.lt.f32 p_out, v, 0f00000000;
    @p_out ret;
    setp.gt.f32 p_out, v, max_y;
    @p_out ret;

    ld.global.u32 use_occ, [params_ptr + 100];
    setp.ne.u32 p_occ, use_occ, 0;
    setp.ge.and.u32 p_occ, occ_count, 3, p_occ;
    @!p_occ bra SKIP_OCC;
    mov.u32 inside, 0;
    mov.u32 i_idx, 0;
    sub.u32 j_idx, occ_count, 1;
OCC_LOOP:
    setp.lt.u32 p_loop, i_idx, occ_count;
    @!p_loop bra OCC_DONE;
    cvt.u64.u32 occ_addr, i_idx;
    shl.b64 occ_addr, occ_addr, 3;
    add.u64 occ_addr, occ_addr, lens_ptr;
    ld.global.f32 xi, [occ_addr + 96];
    ld.global.f32 yi, [occ_addr + 100];
    cvt.u64.u32 occ_addr, j_idx;
    shl.b64 occ_addr, occ_addr, 3;
    add.u64 occ_addr, occ_addr, lens_ptr;
    ld.global.f32 xj, [occ_addr + 96];
    ld.global.f32 yj, [occ_addr + 100];
    setp.gt.f32 p_cond1, yi, v;
    setp.gt.f32 p_cond2, yj, v;
    xor.pred p_toggle, p_cond1, p_cond2;
    @!p_toggle bra OCC_NEXT;
    sub.f32 num, xj, xi;
    sub.f32 t_tmp, v, yi;
    mul.f32 num, num, t_tmp;
    sub.f32 den, yj, yi;
    div.approx.f32 x_int, num, den;
    add.f32 x_int, x_int, xi;
    setp.lt.f32 p_toggle, u, x_int;
    @p_toggle xor.b32 inside, inside, 1;
OCC_NEXT:
    mov.u32 j_idx, i_idx;
    add.u32 i_idx, i_idx, 1;
    bra OCC_LOOP;
OCC_DONE:
    setp.ne.u32 p_occ, inside, 0;
    selp.f32 occ_w, 0f3a83126f, 0f3f800000, p_occ;
    bra DONE_OCC_SEL;
SKIP_OCC:
    mov.f32 occ_w, 0f3f800000;
DONE_OCC_SEL:

    ld.global.f32 lim_rad, [params_ptr + 84];
    sub.f32 t, lim_rad, theta;
    div.approx.f32 t, t, 0f3cd67750;
    max.f32 t, t, 0f00000000;
    min.f32 t, t, 0f3f800000;
    mul.f32 t_tmp, t, 0f40000000;
    sub.f32 t_tmp, 0f40400000, t_tmp;
    mul.f32 t_tmp, t, t_tmp;
    mul.f32 out_w, t, t_tmp;
    mul.f32 out_w, out_w, occ_w;
    mov.f32 out_u, u;
    mov.f32 out_v, v;
    mov.f32 out_th, theta;
    ret;
}

.func (.reg .f32 lr, .reg .f32 lg, .reg .f32 lb) sample_lowpass(
    .reg .u64 src_ptr,
    .reg .u64 params_ptr,
    .reg .f32 u,
    .reg .f32 v,
    .reg .u32 lw,
    .reg .u32 lh,
    .reg .u32 lens_idx,
    .reg .f32 bs
) {
    .reg .f32 mx, my, u_l, u_r, v_u, v_d, tr, tg, tb;
    .reg .u32 wl, hl;
    sub.u32 wl, lw, 1; cvt.rn.f32.u32 mx, wl;
    sub.u32 hl, lh, 1; cvt.rn.f32.u32 my, hl;
    sub.f32 u_l, u, bs; max.f32 u_l, u_l, 0f00000000;
    add.f32 u_r, u, bs; min.f32 u_r, u_r, mx;
    sub.f32 v_u, v, bs; max.f32 v_u, v_u, 0f00000000;
    add.f32 v_d, v, bs; min.f32 v_d, v_d, my;

    mov.f32 lr, 0f00000000; mov.f32 lg, 0f00000000; mov.f32 lb, 0f00000000;
    call.uni (tr, tg, tb), sample_bilinear, (src_ptr, params_ptr, u_l, v, lw, lh, lens_idx);
    add.f32 lr, lr, tr; add.f32 lg, lg, tg; add.f32 lb, lb, tb;

    call.uni (tr, tg, tb), sample_bilinear, (src_ptr, params_ptr, u_r, v, lw, lh, lens_idx);
    add.f32 lr, lr, tr; add.f32 lg, lg, tg; add.f32 lb, lb, tb;

    call.uni (tr, tg, tb), sample_bilinear, (src_ptr, params_ptr, u, v_u, lw, lh, lens_idx);
    add.f32 lr, lr, tr; add.f32 lg, lg, tg; add.f32 lb, lb, tb;

    call.uni (tr, tg, tb), sample_bilinear, (src_ptr, params_ptr, u, v_d, lw, lh, lens_idx);
    add.f32 lr, lr, tr; add.f32 lg, lg, tg; add.f32 lb, lb, tb;

    mul.f32 lr, lr, 0f3e800000;
    mul.f32 lg, lg, 0f3e800000;
    mul.f32 lb, lb, 0f3e800000;
    ret;
}

.visible .entry osv_project(
    .param .u64 param_src,
    .param .u64 param_dst,
    .param .u64 param_params
) {
    .reg .u64 src_ptr, dst_ptr, params_ptr, lens0_ptr, lens1_ptr, out_addr;
    .reg .u32 tid_x, cta_x, bdim_x, col, tid_y, cta_y, bdim_y, row;
    .reg .u32 out_w, out_h, lw, lh, occ0, occ1, out_idx;
    .reg .u32 rr, gg, bb, packed_out;
    .reg .pred p_oob, p_pano, p_corr, p_rad0, p_has0, p_has1, p_both, p_low_lo, p_low_hi, p_two, p_fade;
    .reg .f32 fx_col, fx_row, fw, fh, x, y, scale, aspect, corr, pano_f;
    .reg .f32 lon, lat, sin_lon, cos_lon, sin_lat, cos_lat;
    .reg .f32 px, py, rad, rad2, norm, th, th2, a_arg, tmp_f, sin_th, cos_th;
    .reg .f32 cx, cy, cz;
    .reg .f32 bfx, bfy, bfz, brx, bry, brz, bux, buy, buz, rx, ry, rz;
    .reg .f32 use_seam, g_r, g_g, g_b, bs, s_fade, g_tmp;
    .reg .f32 u0, v0, e0, th0, u1, v1, e1, th1;
    .reg .f32 feath, low_feath, d_th, t_h, s_h, t_l, s_l, wh0, wh1, wl0, wl1, tot_h, tot_l, w_he, w_le;
    .reg .f32 r0, g0, b0, r1, g1, b1, l0r, l0g, l0b, l1r, l1g, l1b;
    .reg .f32 sr, sg, sb;

    ld.param.u64 src_ptr, [param_src];
    ld.param.u64 dst_ptr, [param_dst];
    ld.param.u64 params_ptr, [param_params];

    mov.u32 tid_x, %tid.x;
    mov.u32 cta_x, %ctaid.x;
    mov.u32 bdim_x, %ntid.x;
    mad.lo.u32 col, cta_x, bdim_x, tid_x;

    mov.u32 tid_y, %tid.y;
    mov.u32 cta_y, %ctaid.y;
    mov.u32 bdim_y, %ntid.y;
    mad.lo.u32 row, cta_y, bdim_y, tid_y;

    ld.global.u32 out_w, [params_ptr + 64];
    ld.global.u32 out_h, [params_ptr + 68];
    setp.ge.u32 p_oob, col, out_w;
    @p_oob ret;
    setp.ge.u32 p_oob, row, out_h;
    @p_oob ret;

    cvt.rn.f32.u32 fx_col, col;
    cvt.rn.f32.u32 fx_row, row;
    cvt.rn.f32.u32 fw, out_w;
    cvt.rn.f32.u32 fh, out_h;

    add.f32 x, fx_col, 0f3f000000;
    mul.f32 x, x, 0f40000000;
    div.approx.f32 x, x, fw;
    sub.f32 x, x, 0f3f800000;

    add.f32 y, fx_row, 0f3f000000;
    mul.f32 y, y, 0f40000000;
    div.approx.f32 y, y, fh;
    sub.f32 y, 0f3f800000, y;

    ld.global.f32 scale, [params_ptr + 48];
    ld.global.f32 aspect, [params_ptr + 52];
    ld.global.f32 corr, [params_ptr + 56];
    ld.global.f32 pano_f, [params_ptr + 60];

    setp.gt.f32 p_pano, pano_f, 0f3f000000;
    @!p_pano bra NOT_PANO;
    mul.f32 lon, x, 0f40490fdb;
    mul.f32 lat, y, 0f3fc90fdb;
    sin.approx.f32 sin_lon, lon;
    cos.approx.f32 cos_lon, lon;
    sin.approx.f32 sin_lat, lat;
    cos.approx.f32 cos_lat, lat;
    mul.f32 cx, sin_lon, cos_lat;
    mul.f32 cy, cos_lon, cos_lat;
    mov.f32 cz, sin_lat;
    bra RAY_DONE;

NOT_PANO:
    mul.f32 px, x, scale;
    mul.f32 py, y, scale;
    div.approx.f32 py, py, aspect;
    mul.f32 rad2, px, px;
    fma.rn.f32 rad2, py, py, rad2;
    sqrt.approx.f32 rad, rad2;
    add.f32 norm, rad2, 0f3f800000;
    sqrt.approx.f32 norm, norm;

    setp.eq.f32 p_corr, corr, 0f00000000;
    @!p_corr bra WITH_CORR;
    div.approx.f32 cx, px, norm;
    rcp.approx.f32 cy, norm;
    div.approx.f32 cz, py, norm;
    bra RAY_DONE;

WITH_CORR:
    setp.eq.f32 p_rad0, rad, 0f00000000;
    @!p_rad0 bra NONZERO_RAD;
    mov.f32 cx, 0f00000000;
    mov.f32 cy, 0f3f800000;
    mov.f32 cz, 0f00000000;
    bra RAY_DONE;

NONZERO_RAD:
    call.uni (th), atan_full, (rad);
    mul.f32 a_arg, rad, corr;
    div.approx.f32 a_arg, a_arg, norm;
    max.f32 a_arg, a_arg, 0fbf800000;
    min.f32 a_arg, a_arg, 0f3f800000;
    // asin(a) = atan2(a, sqrt(1 - a*a))
    mul.f32 tmp_f, a_arg, a_arg;
    sub.f32 tmp_f, 0f3f800000, tmp_f;
    max.f32 tmp_f, tmp_f, 0f00000000;
    sqrt.approx.f32 tmp_f, tmp_f;
    call.uni (th2), atan2_f32, (a_arg, tmp_f);
    add.f32 th, th, th2;
    sin.approx.f32 sin_th, th;
    cos.approx.f32 cos_th, th;
    div.approx.f32 cx, px, rad;
    mul.f32 cx, cx, sin_th;
    mov.f32 cy, cos_th;
    div.approx.f32 cz, py, rad;
    mul.f32 cz, cz, sin_th;

RAY_DONE:
    ld.global.f32 bfx, [params_ptr + 0];
    ld.global.f32 bfy, [params_ptr + 4];
    ld.global.f32 bfz, [params_ptr + 8];
    ld.global.f32 brx, [params_ptr + 16];
    ld.global.f32 bry, [params_ptr + 20];
    ld.global.f32 brz, [params_ptr + 24];
    ld.global.f32 bux, [params_ptr + 32];
    ld.global.f32 buy, [params_ptr + 36];
    ld.global.f32 buz, [params_ptr + 40];

    mul.f32 rx, bfx, cy;
    fma.rn.f32 rx, brx, cx, rx;
    fma.rn.f32 rx, bux, cz, rx;

    mul.f32 ry, bfy, cy;
    fma.rn.f32 ry, bry, cx, ry;
    fma.rn.f32 ry, buy, cz, ry;

    mul.f32 rz, bfz, cy;
    fma.rn.f32 rz, brz, cx, rz;
    fma.rn.f32 rz, buz, cz, rz;

    add.u64 lens0_ptr, params_ptr, 112;
    add.u64 lens1_ptr, params_ptr, 336;
    ld.global.u32 occ0, [params_ptr + 104];
    ld.global.u32 occ1, [params_ptr + 108];
    ld.global.u32 lw, [params_ptr + 72];
    ld.global.u32 lh, [params_ptr + 76];

    call.uni (u0, v0, e0, th0), project_lens, (lens0_ptr, params_ptr, rx, ry, rz, occ0);
    call.uni (u1, v1, e1, th1), project_lens, (lens1_ptr, params_ptr, rx, ry, rz, occ1);

    setp.gt.f32 p_has0, e0, 0f00000000;
    setp.gt.f32 p_has1, e1, 0f00000000;
    and.pred p_both, p_has0, p_has1;
    @p_both bra BOTH_LENSES;
    @p_has0 bra ONLY_LENS0;
    @p_has1 bra ONLY_LENS1;
    bra BG_PIXEL;

ONLY_LENS0:
    call.uni (sr, sg, sb), sample_bilinear, (src_ptr, params_ptr, u0, v0, lw, lh, 0);
    bra CLAMP_OUT;

ONLY_LENS1:
    call.uni (sr, sg, sb), sample_bilinear, (src_ptr, params_ptr, u1, v1, lw, lh, 1);
    bra CLAMP_OUT;

BOTH_LENSES:
    ld.global.f32 feath, [params_ptr + 88];
    ld.global.f32 use_seam, [params_ptr + 92];
    max.f32 low_feath, feath, 0f3e7a35dd;
    sub.f32 d_th, th1, th0;

    // High freq weight s_h
    mul.f32 t_h, d_th, 0f3f000000;
    div.approx.f32 t_h, t_h, feath;
    add.f32 t_h, t_h, 0f3f000000;
    max.f32 t_h, t_h, 0f00000000; min.f32 t_h, t_h, 0f3f800000;
    mul.f32 tmp_f, t_h, 0f40000000; sub.f32 tmp_f, 0f40400000, tmp_f;
    mul.f32 tmp_f, t_h, tmp_f; mul.f32 s_h, t_h, tmp_f;

    // Low freq weight s_l
    mul.f32 t_l, d_th, 0f3f000000;
    div.approx.f32 t_l, t_l, low_feath;
    add.f32 t_l, t_l, 0f3f000000;
    max.f32 t_l, t_l, 0f00000000; min.f32 t_l, t_l, 0f3f800000;
    mul.f32 tmp_f, t_l, 0f40000000; sub.f32 tmp_f, 0f40400000, tmp_f;
    mul.f32 tmp_f, t_l, tmp_f; mul.f32 s_l, t_l, tmp_f;

    mul.f32 wh0, s_h, e0;
    sub.f32 tmp_f, 0f3f800000, s_h; mul.f32 wh1, tmp_f, e1;
    add.f32 tot_h, wh0, wh1;
    div.approx.f32 w_he, wh0, tot_h;

    mul.f32 wl0, s_l, e0;
    sub.f32 tmp_f, 0f3f800000, s_l; mul.f32 wl1, tmp_f, e1;
    add.f32 tot_l, wl0, wl1;
    div.approx.f32 w_le, wl0, tot_l;

    // fade = 4 * w_le * (1 - w_le) if use_seam > 0.5
    sub.f32 tmp_f, 0f3f800000, w_le;
    mul.f32 s_fade, w_le, tmp_f;
    mul.f32 s_fade, s_fade, 0f40800000;
    setp.gt.f32 p_fade, use_seam, 0f3f000000;
    setp.gt.and.f32 p_fade, s_fade, 0f00000000, p_fade;

    ld.global.f32 g_r, [params_ptr + 560];
    ld.global.f32 g_g, [params_ptr + 564];
    ld.global.f32 g_b, [params_ptr + 568];
    ld.global.f32 bs, [params_ptr + 572];

    call.uni (r0, g0, b0), sample_bilinear, (src_ptr, params_ptr, u0, v0, lw, lh, 0);
    call.uni (r1, g1, b1), sample_bilinear, (src_ptr, params_ptr, u1, v1, lw, lh, 1);

    @!p_fade bra SKIP_GAIN_C;
    rcp.approx.f32 g_tmp, g_r; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 r0, r0, g_tmp;
    rcp.approx.f32 g_tmp, g_g; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 g0, g0, g_tmp;
    rcp.approx.f32 g_tmp, g_b; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 b0, b0, g_tmp;
    sub.f32 g_tmp, g_r, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 r1, r1, g_tmp;
    sub.f32 g_tmp, g_g, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 g1, g1, g_tmp;
    sub.f32 g_tmp, g_b, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 b1, b1, g_tmp;
SKIP_GAIN_C:

    setp.gt.f32 p_low_lo, w_le, 0f3ba3d70a; // > 0.005
    setp.lt.f32 p_low_hi, w_le, 0f3f7eb852; // < 0.995
    and.pred p_two, p_low_lo, p_low_hi;
    @p_two bra TWO_BAND;

    sub.f32 tmp_f, r0, r1; fma.rn.f32 sr, tmp_f, w_he, r1;
    sub.f32 tmp_f, g0, g1; fma.rn.f32 sg, tmp_f, w_he, g1;
    sub.f32 tmp_f, b0, b1; fma.rn.f32 sb, tmp_f, w_he, b1;
    bra CLAMP_OUT;

TWO_BAND:
    call.uni (l0r, l0g, l0b), sample_lowpass, (src_ptr, params_ptr, u0, v0, lw, lh, 0, bs);
    call.uni (l1r, l1g, l1b), sample_lowpass, (src_ptr, params_ptr, u1, v1, lw, lh, 1, bs);
    @!p_fade bra SKIP_GAIN_L;
    rcp.approx.f32 g_tmp, g_r; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l0r, l0r, g_tmp;
    rcp.approx.f32 g_tmp, g_g; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l0g, l0g, g_tmp;
    rcp.approx.f32 g_tmp, g_b; sub.f32 g_tmp, g_tmp, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l0b, l0b, g_tmp;
    sub.f32 g_tmp, g_r, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l1r, l1r, g_tmp;
    sub.f32 g_tmp, g_g, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l1g, l1g, g_tmp;
    sub.f32 g_tmp, g_b, 0f3f800000; fma.rn.f32 g_tmp, g_tmp, s_fade, 0f3f800000; mul.f32 l1b, l1b, g_tmp;
SKIP_GAIN_L:
    // out = lerp(l1, l0, w_le) + lerp(c1 - l1, c0 - l0, w_he)
    sub.f32 tmp_f, l0r, l1r; fma.rn.f32 sr, tmp_f, w_le, l1r;
    sub.f32 r0, r0, l0r; sub.f32 r1, r1, l1r; sub.f32 tmp_f, r0, r1; fma.rn.f32 sr, tmp_f, w_he, sr; add.f32 sr, sr, r1;

    sub.f32 tmp_f, l0g, l1g; fma.rn.f32 sg, tmp_f, w_le, l1g;
    sub.f32 g0, g0, l0g; sub.f32 g1, g1, l1g; sub.f32 tmp_f, g0, g1; fma.rn.f32 sg, tmp_f, w_he, sg; add.f32 sg, sg, g1;

    sub.f32 tmp_f, l0b, l1b; fma.rn.f32 sb, tmp_f, w_le, l1b;
    sub.f32 b0, b0, l0b; sub.f32 b1, b1, l1b; sub.f32 tmp_f, b0, b1; fma.rn.f32 sb, tmp_f, w_he, sb; add.f32 sb, sb, b1;
    bra CLAMP_OUT;
BG_PIXEL:
    mov.f32 sr, 0f41500000;
    mov.f32 sg, 0f41880000;
    mov.f32 sb, 0f41b00000;
CLAMP_OUT:
    max.f32 sr, sr, 0f00000000; min.f32 sr, sr, 0f437f0000; cvt.rni.u32.f32 rr, sr;
    max.f32 sg, sg, 0f00000000; min.f32 sg, sg, 0f437f0000; cvt.rni.u32.f32 gg, sg;
    max.f32 sb, sb, 0f00000000; min.f32 sb, sb, 0f437f0000; cvt.rni.u32.f32 bb, sb;
    // basis_right.w selects packed RGB10 for the high-precision export path.
    {
        .reg .pred wide;
        ld.global.f32 tmp_f, [params_ptr + 28];
        setp.gt.f32 wide, tmp_f, 0f00000000;
        @!wide bra WRITE_OUT;
        mul.f32 sr, sr, 0f40806060; cvt.rni.u32.f32 rr, sr;
        mul.f32 sg, sg, 0f40806060; cvt.rni.u32.f32 gg, sg;
        mul.f32 sb, sb, 0f40806060; cvt.rni.u32.f32 bb, sb;
        shl.b32 gg, gg, 10;
        shl.b32 bb, bb, 20;
        or.b32 packed_out, rr, gg;
        or.b32 packed_out, packed_out, bb;
        bra STORE_PIXEL;
    }
WRITE_OUT:
    shl.b32 gg, gg, 8;
    shl.b32 bb, bb, 16;
    or.b32 packed_out, rr, gg;
    or.b32 packed_out, packed_out, bb;
    or.b32 packed_out, packed_out, 0xff000000;

STORE_PIXEL:
    mad.lo.u32 out_idx, row, out_w, col;
    cvt.u64.u32 out_addr, out_idx;
    shl.b64 out_addr, out_addr, 2;
    add.u64 out_addr, dst_ptr, out_addr;
    st.global.u32 [out_addr], packed_out;
    ret;
}
\0";

pub struct CudaRenderer {
    api: CudaApi,
    device_name: String,
    ctx: CuContext,
    module: CuModule,
    func: CuFunction,
    d_params: CuDevicePtr,
    d_src: Option<(usize, CuDevicePtr)>,
    d_dst: Option<(usize, CuDevicePtr)>,
    h_src: Option<(usize, *mut u8)>,
    uploaded_token: Option<(u64, u8)>,
}

impl CudaRenderer {
    pub fn new() -> Result<Self> {
        let api = unsafe { CudaApi::load() }?;
        check_cu(unsafe { (api.cu_init)(0) }, "cuInit")?;
        let mut count = 0;
        check_cu(
            unsafe { (api.cu_device_get_count)(&mut count) },
            "cuDeviceGetCount",
        )?;
        ensure!(count > 0, "No hay dispositivos CUDA disponibles");

        let mut dev: CuDevice = 0;
        check_cu(unsafe { (api.cu_device_get)(&mut dev, 0) }, "cuDeviceGet")?;
        let mut name_buf = [0_i8; 128];
        check_cu(
            unsafe { (api.cu_device_get_name)(name_buf.as_mut_ptr(), 128, dev) },
            "cuDeviceGetName",
        )?;
        let device_name = unsafe { CStr::from_ptr(name_buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();

        // CU_CTX_SCHED_BLOCKING_SYNC (0x04): yield CPU thread instead of busy-spinning
        // so Windows WDDM preemption / concurrent FFmpeg NVDEC never locks up the UI thread.
        const CU_CTX_SCHED_BLOCKING_SYNC: c_uint = 0x04;
        let mut ctx: CuContext = ptr::null_mut();
        check_cu(
            unsafe { (api.cu_ctx_create)(&mut ctx, CU_CTX_SCHED_BLOCKING_SYNC, dev) },
            "cuCtxCreate",
        )?;

        let mut module: CuModule = ptr::null_mut();
        let mut err_log = [0_u8; 4096];
        let mut opt_keys: [c_uint; 2] = [5, 6]; // CU_JIT_ERROR_LOG_BUFFER, CU_JIT_ERROR_LOG_BUFFER_SIZE_BYTES
        let mut opt_vals: [*mut c_void; 2] =
            [err_log.as_mut_ptr().cast(), err_log.len() as *mut c_void];
        let load_res = unsafe {
            (api.cu_module_load_data_ex)(
                &mut module,
                OSV_PROJECT_PTX.as_ptr().cast(),
                2,
                opt_keys.as_mut_ptr(),
                opt_vals.as_mut_ptr(),
            )
        };
        if load_res != CUDA_SUCCESS {
            let msg_len = err_log
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(err_log.len());
            let jit_msg = String::from_utf8_lossy(&err_log[..msg_len])
                .trim()
                .to_owned();
            unsafe {
                (api.cu_ctx_destroy)(ctx);
            }
            anyhow::bail!("Error CUDA en cuModuleLoadDataEx (código {load_res}): {jit_msg}");
        }

        let mut func: CuFunction = ptr::null_mut();
        if let Err(err) = check_cu(
            unsafe {
                (api.cu_module_get_function)(&mut func, module, b"osv_project\0".as_ptr().cast())
            },
            "cuModuleGetFunction",
        ) {
            unsafe {
                (api.cu_module_unload)(module);
                (api.cu_ctx_destroy)(ctx);
            }
            return Err(err);
        }

        let mut d_params: CuDevicePtr = 0;
        if let Err(err) = check_cu(
            unsafe { (api.cu_mem_alloc)(&mut d_params, size_of::<GpuParams>()) },
            "cuMemAlloc(params)",
        ) {
            unsafe {
                (api.cu_module_unload)(module);
                (api.cu_ctx_destroy)(ctx);
            }
            return Err(err);
        }

        Ok(Self {
            api,
            device_name,
            ctx,
            module,
            func,
            d_params,
            d_src: None,
            d_dst: None,
            h_src: None,
            uploaded_token: None,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn render_rgba(
        &mut self,
        frame: &VideoFrame,
        frame_token: u64,
        params: &GpuParams,
    ) -> Result<Vec<u8>> {
        check_cu(
            unsafe { (self.api.cu_ctx_set_current)(self.ctx) },
            "cuCtxSetCurrent",
        )?;

        let src_bytes = match frame {
            VideoFrame::Rgb24(img) => img.width() as usize * img.height() as usize * 4,
            VideoFrame::Nv12(nv12) => nv12.as_bytes().len(),
            VideoFrame::P010(p010) => p010.as_bytes().len(),
        };
        let out_bytes = params.dims[0] as usize * params.dims[1] as usize * 4;

        if self.d_src.is_none_or(|(sz, _)| sz < src_bytes) {
            if let Some((_, ptr)) = self.d_src.take() {
                unsafe {
                    (self.api.cu_mem_free)(ptr);
                }
            }
            let mut ptr: CuDevicePtr = 0;
            check_cu(
                unsafe { (self.api.cu_mem_alloc)(&mut ptr, src_bytes) },
                "cuMemAlloc(src)",
            )?;
            self.d_src = Some((src_bytes, ptr));
            self.uploaded_token = None;
        }
        if self.h_src.is_none_or(|(sz, _)| sz < src_bytes) {
            if let Some((_, ptr)) = self.h_src.take() {
                unsafe {
                    (self.api.cu_mem_free_host)(ptr.cast());
                }
            }
            let mut ptr: *mut c_void = ptr::null_mut();
            if unsafe { (self.api.cu_mem_alloc_host)(&mut ptr, src_bytes) } == CUDA_SUCCESS
                && !ptr.is_null()
            {
                self.h_src = Some((src_bytes, ptr.cast()));
            }
        }
        if self.d_dst.is_none_or(|(sz, _)| sz < out_bytes) {
            if let Some((_, ptr)) = self.d_dst.take() {
                unsafe {
                    (self.api.cu_mem_free)(ptr);
                }
            }
            let mut ptr: CuDevicePtr = 0;
            check_cu(
                unsafe { (self.api.cu_mem_alloc)(&mut ptr, out_bytes) },
                "cuMemAlloc(dst)",
            )?;
            self.d_dst = Some((out_bytes, ptr));
        }

        let mut d_src_ptr = self.d_src.unwrap().1;
        let mut d_dst_ptr = self.d_dst.unwrap().1;
        let mut d_params_ptr = self.d_params;

        check_cu(
            unsafe {
                (self.api.cu_memcpy_htod)(
                    d_params_ptr,
                    (params as *const GpuParams).cast(),
                    size_of::<GpuParams>(),
                )
            },
            "cuMemcpyHtoD(params)",
        )?;

        if self.uploaded_token != Some((frame_token, frame.format_code())) {
            match frame {
                VideoFrame::Rgb24(img) => {
                    let packed = rgb_to_packed_u32(img);
                    let src_ptr = if let Some((_, pinned)) = self.h_src {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                packed.as_ptr().cast::<u8>(),
                                pinned,
                                src_bytes,
                            );
                        }
                        pinned.cast::<c_void>()
                    } else {
                        packed.as_ptr().cast()
                    };
                    check_cu(
                        unsafe { (self.api.cu_memcpy_htod)(d_src_ptr, src_ptr, src_bytes) },
                        "cuMemcpyHtoD(src)",
                    )?;
                }
                VideoFrame::Nv12(nv12) => {
                    let bytes = nv12.as_bytes();
                    let src_ptr = if let Some((_, pinned)) = self.h_src {
                        unsafe {
                            ptr::copy_nonoverlapping(bytes.as_ptr(), pinned, src_bytes);
                        }
                        pinned.cast::<c_void>()
                    } else {
                        bytes.as_ptr().cast()
                    };
                    check_cu(
                        unsafe { (self.api.cu_memcpy_htod)(d_src_ptr, src_ptr, src_bytes) },
                        "cuMemcpyHtoD(src)",
                    )?;
                }
                VideoFrame::P010(p010) => {
                    let bytes = p010.as_bytes();
                    let src_ptr = if let Some((_, pinned)) = self.h_src {
                        unsafe {
                            ptr::copy_nonoverlapping(bytes.as_ptr(), pinned, src_bytes);
                        }
                        pinned.cast::<c_void>()
                    } else {
                        bytes.as_ptr().cast()
                    };
                    check_cu(
                        unsafe { (self.api.cu_memcpy_htod)(d_src_ptr, src_ptr, src_bytes) },
                        "cuMemcpyHtoD(src)",
                    )?;
                }
            }
            self.uploaded_token = Some((frame_token, frame.format_code()));
        }

        let gx = params.dims[0].div_ceil(16);
        let gy = params.dims[1].div_ceil(16);
        let mut args: [*mut c_void; 3] = [
            (&mut d_src_ptr as *mut CuDevicePtr).cast(),
            (&mut d_dst_ptr as *mut CuDevicePtr).cast(),
            (&mut d_params_ptr as *mut CuDevicePtr).cast(),
        ];

        check_cu(
            unsafe {
                (self.api.cu_launch_kernel)(
                    self.func,
                    gx,
                    gy,
                    1,
                    16,
                    16,
                    1,
                    0,
                    ptr::null_mut(),
                    args.as_mut_ptr(),
                    ptr::null_mut(),
                )
            },
            "cuLaunchKernel",
        )?;
        check_cu(
            unsafe { (self.api.cu_ctx_synchronize)() },
            "cuCtxSynchronize",
        )?;

        let mut out = vec![0_u8; out_bytes];
        check_cu(
            unsafe { (self.api.cu_memcpy_dtoh)(out.as_mut_ptr().cast(), d_dst_ptr, out_bytes) },
            "cuMemcpyDtoH(dst)",
        )?;
        Ok(out)
    }
}

impl Drop for CudaRenderer {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.cu_ctx_set_current)(self.ctx);
            if let Some((_, ptr)) = self.h_src.take() {
                let _ = (self.api.cu_mem_free_host)(ptr.cast());
            }
            if let Some((_, ptr)) = self.d_src.take() {
                let _ = (self.api.cu_mem_free)(ptr);
            }
            if let Some((_, ptr)) = self.d_dst.take() {
                let _ = (self.api.cu_mem_free)(ptr);
            }
            if self.d_params != 0 {
                let _ = (self.api.cu_mem_free)(self.d_params);
            }
            let _ = (self.api.cu_module_unload)(self.module);
            let _ = (self.api.cu_ctx_destroy)(self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::{ActiveBackendKind, BackendEngine, ComputeBackend},
        motion::Rotation,
        osv::{Calibration, Clip, Quaternion},
        projection::{Camera, GpuLens, Lens, StitchOptions},
    };
    use std::mem::offset_of;

    fn synthetic_clip() -> Clip {
        let master = Lens::from_calibration(Calibration {
            fx: 40.0,
            fy: 40.0,
            cx: 64.0,
            cy: 64.0,
            k1: 0.05,
            k2: -0.01,
            k3: 0.002,
            k4: -0.001,
            k5: 0.0002,
            p: vec![0.0008, 0.0006],
            occlusion_pt_x: vec![40.0, 88.0, 88.0, 40.0],
            occlusion_pt_y: vec![100.0, 100.0, 125.0, 125.0],
            width: 128.0,
            height: 128.0,
            model: 8.0,
            tangent_coeff: vec![0.0008, 0.0006],
            rotation: Some(Quaternion {
                w: 0.70710677,
                x: 0.70710677,
                y: 0.0,
                z: 0.0,
            }),
        })
        .unwrap();
        let slave = Lens::from_calibration(Calibration {
            fx: 40.0,
            fy: 40.0,
            cx: 64.0,
            cy: 64.0,
            k1: 0.05,
            k2: -0.01,
            k3: 0.002,
            k4: -0.001,
            k5: 0.0002,
            p: vec![0.0001, 0.0007],
            occlusion_pt_x: vec![40.0, 88.0, 88.0, 40.0],
            occlusion_pt_y: vec![100.0, 100.0, 125.0, 125.0],
            width: 128.0,
            height: 128.0,
            model: 8.0,
            tangent_coeff: vec![0.0001, 0.0007],
            rotation: Some(Quaternion {
                w: 0.0,
                x: 0.0,
                y: -0.70710677,
                z: 0.70710677,
            }),
        })
        .unwrap();

        let mut frame = RgbImage::new(256, 128);
        for y in 0..128 {
            for x in 0..256 {
                frame.put_pixel(
                    x,
                    y,
                    image::Rgb([
                        ((x * 3 + y * 5) % 256) as u8,
                        ((x * 7 + y * 2) % 256) as u8,
                        ((x * 11 + y * 13) % 256) as u8,
                    ]),
                );
            }
        }
        Clip {
            lenses: [master, slave],
            frame: VideoFrame::Rgb24(frame),
        }
    }

    fn synthetic_nv12_clip() -> Clip {
        let base = synthetic_clip();
        let w = 256usize;
        let h = 128usize;
        let mut nv12 = vec![0_u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                nv12[y * w + x] = (16 + ((x * 5 + y * 9) % 219)) as u8;
            }
        }
        let uv_base = w * h;
        for cy in 0..(h / 2) {
            for cx in 0..(w / 2) {
                let idx = uv_base + cy * w + cx * 2;
                nv12[idx] = (32 + ((cx * 7 + cy * 11) % 192)) as u8;
                nv12[idx + 1] = (40 + ((cx * 13 + cy * 3) % 184)) as u8;
            }
        }
        Clip {
            lenses: base.lenses,
            frame: VideoFrame::from_nv12(w as u32, h as u32, nv12).unwrap(),
        }
    }

    fn synthetic_p010_clip() -> Clip {
        let base = synthetic_clip();
        let w = 256usize;
        let h = 128usize;
        let mut p010 = vec![0_u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let y10 = (64 + ((x * 19 + y * 37) % 876)) as u16;
                let bytes = (y10 << 6).to_le_bytes();
                let off = (y * w + x) * 2;
                p010[off] = bytes[0];
                p010[off + 1] = bytes[1];
            }
        }
        let uv_base = w * h * 2;
        for cy in 0..(h / 2) {
            for cx in 0..(w / 2) {
                let u10 = (128 + ((cx * 27 + cy * 43) % 768)) as u16;
                let v10 = (160 + ((cx * 51 + cy * 13) % 720)) as u16;
                let off = uv_base + (cy * w + cx * 2) * 2;
                let ub = (u10 << 6).to_le_bytes();
                let vb = (v10 << 6).to_le_bytes();
                p010[off] = ub[0];
                p010[off + 1] = ub[1];
                p010[off + 2] = vb[0];
                p010[off + 3] = vb[1];
            }
        }
        Clip {
            lenses: base.lenses,
            frame: VideoFrame::from_p010(w as u32, h as u32, p010).unwrap(),
        }
    }

    #[test]
    fn gpu_params_layout_matches_ptx_and_wgsl() {
        assert_eq!(offset_of!(GpuParams, basis_forward), 0);
        assert_eq!(offset_of!(GpuParams, basis_right), 16);
        assert_eq!(offset_of!(GpuParams, basis_up), 32);
        assert_eq!(offset_of!(GpuParams, cam_flags), 48);
        assert_eq!(offset_of!(GpuParams, dims), 64);
        assert_eq!(offset_of!(GpuParams, stitch), 80);
        assert_eq!(offset_of!(GpuParams, stitch_flags), 96);
        assert_eq!(offset_of!(GpuParams, lenses), 112);
        assert_eq!(size_of::<GpuLens>(), 224);
        assert_eq!(offset_of!(GpuLens, occlusion), 96);
        assert_eq!(offset_of!(GpuParams, seam_gain), 560);
        assert_eq!(size_of::<GpuParams>(), 576);
    }

    #[test]
    fn gpu_backends_match_cpu_projection() {
        let rgb_clip = synthetic_clip();
        let nv12_clip = synthetic_nv12_clip();
        let p010_clip = synthetic_p010_clip();
        let cases = [
            (
                Camera {
                    yaw: 35.0,
                    pitch: -12.0,
                    fov: 95.0,
                    roll: 10.0,
                    correction: 0.0,
                    panorama: false,
                },
                StitchOptions::default(),
            ),
            (
                Camera {
                    yaw: -45.0,
                    pitch: 20.0,
                    fov: 150.0,
                    roll: 0.0,
                    correction: 0.75,
                    panorama: false,
                },
                StitchOptions {
                    use_tangent: true,
                    use_occlusion: true,
                    use_seam_align: true,
                    feather_tenths_deg: 60,
                },
            ),
            (
                Camera {
                    panorama: true,
                    ..Camera::default()
                },
                StitchOptions {
                    use_tangent: true,
                    use_occlusion: true,
                    use_seam_align: true,
                    feather_tenths_deg: 40,
                },
            ),
        ];

        let mut cpu = BackendEngine::new(ComputeBackend::Cpu);
        let mut wgpu = BackendEngine::new(ComputeBackend::Wgpu);
        let mut cuda = BackendEngine::new(ComputeBackend::Cuda);

        eprintln!(
            "GPU tests: {} / {}",
            wgpu.status_label(),
            cuda.status_label()
        );
        for (fmt_idx, (fmt_name, clip)) in [
            ("rgb24", &rgb_clip),
            ("nv12", &nv12_clip),
            ("p010", &p010_clip),
        ]
        .into_iter()
        .enumerate()
        {
            let token = fmt_idx as u64 + 1;
            for (idx, (cam, opts)) in cases.iter().enumerate() {
                if fmt_name == "p010" {
                    let reference =
                        cpu.render_rgb48(clip, token, *cam, Rotation::IDENTITY, *opts, 96, 54);
                    assert!(reference.iter().any(|v| v % 257 != 0));
                    for device in [&mut wgpu, &mut cuda] {
                        if device.active_kind() == ActiveBackendKind::Cpu {
                            continue;
                        }
                        let actual = device.render_rgb48(
                            clip,
                            token,
                            *cam,
                            Rotation::IDENTITY,
                            *opts,
                            96,
                            54,
                        );
                        let diff = actual
                            .iter()
                            .zip(&reference)
                            .map(|(a, b)| a.abs_diff(*b))
                            .max()
                            .unwrap();
                        assert!(
                            diff <= 514,
                            "{} RGB10 case {idx} delta {diff}",
                            device.status_label()
                        );
                    }
                }
                let ref_rgba =
                    cpu.render_rgba(clip, token, *cam, Rotation::IDENTITY, *opts, 96, 54);
                if wgpu.active_kind() == ActiveBackendKind::Wgpu {
                    let got =
                        wgpu.render_rgba(clip, token, *cam, Rotation::IDENTITY, *opts, 96, 54);
                    let max_diff = ref_rgba
                        .iter()
                        .zip(&got)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    assert!(
                        max_diff <= 2,
                        "wgpu {fmt_name} case {idx} max_diff={max_diff}"
                    );
                }
                if let Some(err) = cuda.cuda_error() {
                    assert!(
                        !err.contains("cuModuleLoadDataEx") && !err.contains("ptxas"),
                        "CUDA PTX compile error: {err}"
                    );
                }
                if cuda.active_kind() == ActiveBackendKind::Cuda {
                    let got =
                        cuda.render_rgba(clip, token, *cam, Rotation::IDENTITY, *opts, 96, 54);
                    let max_diff = ref_rgba
                        .iter()
                        .zip(&got)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    assert!(
                        max_diff <= 2,
                        "cuda {fmt_name} case {idx} max_diff={max_diff}"
                    );
                }
            }
        }
    }

    #[test]
    fn fused_wgpu_project_and_grade_matches_separate_passes() {
        let clip = synthetic_p010_clip();
        let cam = Camera::default();
        let opts = StitchOptions::default();
        let adj = crate::timeline::ImageAdjustments {
            exposure: 0.35,
            contrast: 0.2,
            saturation: 0.25,
            temperature: 0.15,
            light_balance: 0.4,
            sharpness: 0.2,
            ..Default::default()
        };
        let mut wgpu = BackendEngine::new(ComputeBackend::Wgpu);
        if wgpu.active_kind() != ActiveBackendKind::Wgpu {
            return;
        }
        let (w, h) = (96, 54);
        let mut sep_rgb48 = wgpu.render_rgb48(&clip, 10, cam, Rotation::IDENTITY, opts, w, h);
        wgpu.grade(&mut sep_rgb48, w, h, 3, &adj);
        let fused_rgb48 =
            wgpu.render_and_grade_rgb48(&clip, 10, cam, Rotation::IDENTITY, opts, w, h, &adj);
        let max_rgb48_diff = sep_rgb48
            .iter()
            .zip(&fused_rgb48)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(
            max_rgb48_diff <= 600,
            "fused wgpu RGB48 max_diff={max_rgb48_diff}"
        );

        // Fused RGBA8 runs projection -> 16-bit unorm VRAM -> grading (no 8-bit intermediate loss),
        // so it matches the 16-bit RGB48 reference within <= 2 LSB (including ±0.5 LSB TPDF dither).
        let fused_rgba =
            wgpu.render_and_grade_rgba(&clip, 10, cam, Rotation::IDENTITY, opts, w, h, &adj);
        let mut max_rgba_diff = 0u8;
        for (px4, px3) in fused_rgba.chunks_exact(4).zip(sep_rgb48.chunks_exact(3)) {
            for c in 0..3 {
                let ref8 = ((u32::from(px3[c]) + 128) / 257).min(255) as u8;
                max_rgba_diff = max_rgba_diff.max(px4[c].abs_diff(ref8));
            }
        }
        assert!(
            max_rgba_diff <= 3,
            "fused wgpu RGBA8 vs 16-bit ref max_diff={max_rgba_diff}"
        );
    }

    #[test]
    #[ignore = "requiere la muestra OSV-001 y FFmpeg"]
    fn benchmark_backends_on_osv() -> anyhow::Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?;
        let source = crate::osv::Source::open(std::path::Path::new(&path))?;
        let decoder = source.decoder(std::path::Path::new(&path), 0, || {})?;
        let clip = Clip {
            lenses: source.lenses,
            frame: decoder.first()?,
        };
        drop(decoder);
        for size in [[1280, 720], [2560, 1280]] {
            println!(
                "\n=== Benchmark {}x{} (src {}x{}) ===",
                size[0],
                size[1],
                clip.frame.width(),
                clip.frame.height()
            );
            for row in crate::backend::benchmark_clip(&clip, StitchOptions::default(), size, 20) {
                println!(
                    "  {:<28} | camara={:6.2} ms ({:5.1} fps) | nuevo_frame={:6.2} ms ({:5.1} fps)",
                    row.device,
                    row.camera_ms,
                    1000.0 / row.camera_ms,
                    row.upload_ms,
                    1000.0 / row.upload_ms
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "perfilado de cada etapa en calidad Original con OSV-001"]
    fn profile_original_pipeline() -> anyhow::Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?;
        let source = crate::osv::Source::open_with_quality(
            std::path::Path::new(&path),
            crate::osv::PreviewQuality::Original,
        )?;
        let decoder = source.decoder(std::path::Path::new(&path), 0, || {})?;

        let t_first = std::time::Instant::now();
        let first = decoder.first()?;
        let first_ms = t_first.elapsed().as_secs_f64() * 1000.0;

        let mut received = 0usize;
        let t_stream = std::time::Instant::now();
        while received < 20 && t_stream.elapsed().as_secs_f64() < 5.0 {
            match decoder.poll()? {
                crate::osv::PollFrame::Ready(_) => received += 1,
                crate::osv::PollFrame::Pending => {
                    std::thread::sleep(std::time::Duration::from_millis(2))
                }
                crate::osv::PollFrame::Eof => break,
            }
        }
        let decode_ms = t_stream.elapsed().as_secs_f64() * 1000.0 / received.max(1) as f64;
        drop(decoder);

        let clip = Clip {
            lenses: source.lenses,
            frame: first,
        };
        let opts = StitchOptions::default();
        let mut engine = BackendEngine::new(ComputeBackend::Cuda);
        assert!(matches!(engine.active_kind(), ActiveBackendKind::Cuda));

        let size = [1280usize, 720usize];
        let _ = engine.render_rgba(
            &clip,
            1,
            Camera::default(),
            Rotation::IDENTITY,
            opts,
            size[0],
            size[1],
        );

        let iters = 10usize;
        let t_gain = std::time::Instant::now();
        for _ in 0..iters {
            let _ = crate::projection::compute_seam_gain(&clip, opts);
        }
        let gain_ms = t_gain.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        let pack_ms = if let Some(rgb) = clip.frame.as_rgb() {
            let t_pack = std::time::Instant::now();
            for _ in 0..iters {
                let _ = crate::backend::rgb_to_packed_u32(rgb);
            }
            t_pack.elapsed().as_secs_f64() * 1000.0 / iters as f64
        } else {
            0.0
        };

        let t_cam = std::time::Instant::now();
        for i in 0..iters {
            let cam = Camera {
                yaw: i as f32 * 5.0,
                ..Camera::default()
            };
            let _ = engine.render_rgba(&clip, 1, cam, Rotation::IDENTITY, opts, size[0], size[1]);
        }
        let cam_ms = t_cam.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        let t_up = std::time::Instant::now();
        for i in 0..iters {
            let cam = Camera {
                yaw: i as f32 * 5.0,
                ..Camera::default()
            };
            let _ = engine.render_rgba(
                &clip,
                100 + i as u64,
                cam,
                Rotation::IDENTITY,
                opts,
                size[0],
                size[1],
            );
        }
        let up_ms = t_up.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        let mut rgba_dummy = vec![0_u8; size[0] * size[1] * 4];
        let t_egui = std::time::Instant::now();
        for _ in 0..iters {
            rgba_dummy[0] ^= 1;
            let _img = eframe::egui::ColorImage::from_rgba_unmultiplied(size, &rgba_dummy);
        }
        let egui_ms = t_egui.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        let hd = [1920usize, 1080usize];
        let mut wgpu = BackendEngine::new(ComputeBackend::Wgpu);
        let _ = wgpu.render_rgba(
            &clip,
            1,
            Camera::default(),
            Rotation::IDENTITY,
            opts,
            size[0],
            size[1],
        );
        let t_wgpu = std::time::Instant::now();
        for i in 0..iters {
            let cam = Camera {
                yaw: i as f32 * 5.0,
                ..Camera::default()
            };
            let _ = wgpu.render_rgba(
                &clip,
                200 + i as u64,
                cam,
                Rotation::IDENTITY,
                opts,
                size[0],
                size[1],
            );
        }
        let wgpu_up_ms = t_wgpu.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        let _ = engine.render_rgba(
            &clip,
            1,
            Camera::default(),
            Rotation::IDENTITY,
            opts,
            hd[0],
            hd[1],
        );
        let t_hd = std::time::Instant::now();
        for i in 0..iters {
            let cam = Camera {
                yaw: i as f32 * 5.0,
                ..Camera::default()
            };
            let _ = engine.render_rgba(
                &clip,
                300 + i as u64,
                cam,
                Rotation::IDENTITY,
                opts,
                hd[0],
                hd[1],
            );
        }
        let cuda_1080_ms = t_hd.elapsed().as_secs_f64() * 1000.0 / iters as f64;

        println!(
            "\n=== Perfilado Original (src {}x{} -> view {}x{}) ===",
            clip.frame.width(),
            clip.frame.height(),
            size[0],
            size[1]
        );
        println!(
            "  FFmpeg decode+pipe: first={first_ms:.1} ms | stream={decode_ms:.2} ms/f ({:.1} fps, {received}f)",
            1000.0 / decode_ms
        );
        println!("  1. compute_seam_gain (CPU):       {gain_ms:.2} ms");
        println!("  2. rgb_to_packed_u32 (CPU):       {pack_ms:.2} ms");
        println!("  3. CUDA render (mismo frame):     {cam_ms:.2} ms");
        println!("  4. CUDA render (nuevo frame tot): {up_ms:.2} ms");
        println!(
            "     -> upload+kernel diff (4-3-2-1): {:.2} ms",
            (up_ms - cam_ms - pack_ms - gain_ms)
        );
        println!("  5. egui ColorImage copy (CPU):    {egui_ms:.2} ms");
        println!("  6. wgpu 720p nuevo frame tot:     {wgpu_up_ms:.2} ms");
        println!("  7. CUDA 1080p nuevo frame tot:    {cuda_1080_ms:.2} ms");
        Ok(())
    }

    #[test]
    fn distinct_frame_tokens_refresh_gpu_posters_for_multiple_videos() {
        let mut clip_red = synthetic_clip();
        let mut red_img = RgbImage::new(256, 128);
        for px in red_img.pixels_mut() {
            *px = image::Rgb([230, 30, 30]);
        }
        clip_red.frame = VideoFrame::Rgb24(red_img);

        let mut clip_blue = synthetic_clip();
        let mut blue_img = RgbImage::new(256, 128);
        for px in blue_img.pixels_mut() {
            *px = image::Rgb([30, 40, 235]);
        }
        clip_blue.frame = VideoFrame::Rgb24(blue_img);

        let mut engine = crate::backend::BackendEngine::new(crate::backend::ComputeBackend::Auto);
        for mode in [
            crate::backend::ComputeBackend::Auto,
            crate::backend::ComputeBackend::Wgpu,
            crate::backend::ComputeBackend::Cpu,
        ] {
            engine.select(mode);
            let t1 = crate::playback::next_frame_token();
            let t2 = crate::playback::next_frame_token();
            assert_ne!(t1, t2);
            let p1 = engine.render_rgba(
                &clip_red,
                t1,
                Camera::default(),
                Rotation::IDENTITY,
                StitchOptions::default(),
                64,
                36,
            );
            let p2 = engine.render_rgba(
                &clip_blue,
                t2,
                Camera::default(),
                Rotation::IDENTITY,
                StitchOptions::default(),
                64,
                36,
            );
            let label = mode.label();
            assert_ne!(
                p1, p2,
                "Second video poster reused first video's cached GPU frame on {label}"
            );
            let center = (18 * 64 + 32) * 4;
            assert!(p1[center] > p1[center + 2], "p1 should be red on {label}");
            assert!(p2[center + 2] > p2[center], "p2 should be blue on {label}");
        }
    }
}
