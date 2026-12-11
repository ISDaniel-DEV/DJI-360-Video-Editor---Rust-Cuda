use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    mem::size_of,
    ptr,
};

use anyhow::{Context, Result, ensure};
use image::RgbImage;
use libloading::Library;

use crate::{backend::rgb_to_packed_u32, projection::GpuParams};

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
            cu_memcpy_htod: sym!(b"cuMemcpyHtoD_v2\0"),
            cu_memcpy_dtoh: sym!(b"cuMemcpyDtoH_v2\0"),
            cu_launch_kernel: sym!(b"cuLaunchKernel\0"),
            _lib: lib,
        })
    }
}

fn check_cu(code: CuResult, op: &str) -> Result<()> {
    ensure!(
        code == CUDA_SUCCESS,
        "Error CUDA en {op} (código {code})"
    );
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

.func (.reg .u32 packed) sample_bilinear(
    .reg .u64 src_ptr,
    .reg .f32 u,
    .reg .f32 v,
    .reg .u32 lw,
    .reg .u32 lh,
    .reg .u32 lens_idx
) {
    .reg .u32 x, y, right, below, stride, offset, x0, tmp1, idx, p00, p10, p01, p11;
    .reg .u32 r00, g00, b00, r10, g10, b10, r01, g01, b01, r11, g11, b11;
    .reg .u64 addr;
    .reg .f32 dx, dy, fx, fy, idx1, idy1;
    .reg .f32 c00, c10, c01, c11, top, bot, resf;
    .reg .u32 rr, gg, bb;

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
    and.b32 r00, p00, 255; and.b32 r10, p10, 255; and.b32 r01, p01, 255; and.b32 r11, p11, 255;
    cvt.rn.f32.u32 c00, r00; cvt.rn.f32.u32 c10, r10; cvt.rn.f32.u32 c01, r01; cvt.rn.f32.u32 c11, r11;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 resf, top, idy1; fma.rn.f32 resf, bot, dy, resf;
    cvt.rni.u32.f32 rr, resf;

    // Green
    shr.b32 g00, p00, 8; and.b32 g00, g00, 255;
    shr.b32 g10, p10, 8; and.b32 g10, g10, 255;
    shr.b32 g01, p01, 8; and.b32 g01, g01, 255;
    shr.b32 g11, p11, 8; and.b32 g11, g11, 255;
    cvt.rn.f32.u32 c00, g00; cvt.rn.f32.u32 c10, g10; cvt.rn.f32.u32 c01, g01; cvt.rn.f32.u32 c11, g11;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 resf, top, idy1; fma.rn.f32 resf, bot, dy, resf;
    cvt.rni.u32.f32 gg, resf;

    // Blue
    shr.b32 b00, p00, 16; and.b32 b00, b00, 255;
    shr.b32 b10, p10, 16; and.b32 b10, b10, 255;
    shr.b32 b01, p01, 16; and.b32 b01, b01, 255;
    shr.b32 b11, p11, 16; and.b32 b11, b11, 255;
    cvt.rn.f32.u32 c00, b00; cvt.rn.f32.u32 c10, b10; cvt.rn.f32.u32 c01, b01; cvt.rn.f32.u32 c11, b11;
    mul.f32 top, c00, idx1; fma.rn.f32 top, c10, dx, top;
    mul.f32 bot, c01, idx1; fma.rn.f32 bot, c11, dx, bot;
    mul.f32 resf, top, idy1; fma.rn.f32 resf, bot, dy, resf;
    cvt.rni.u32.f32 bb, resf;

    shl.b32 gg, gg, 8;
    shl.b32 bb, bb, 16;
    or.b32 packed, rr, gg;
    or.b32 packed, packed, bb;
    ret;
}

.func (.reg .f32 out_u, .reg .f32 out_v, .reg .f32 out_w) project_lens(
    .reg .u64 lens_ptr,
    .reg .u64 params_ptr,
    .reg .f32 rx,
    .reg .f32 ry,
    .reg .f32 rz,
    .reg .u32 occ_count
) {
    .reg .f32 m00, m01, m02, m10, m11, m12, m20, m21, m22;
    .reg .f32 lz, lx, ly, cos_lim, lim_rad, feath_rad, rho, theta, t2;
    .reg .f32 k1, k2, k3, k4, k5, p1, p2, r, factor, a, b, r2, ab2, da, db;
    .reg .f32 fx, fy, cx, cy, u, v, max_x, max_y, t, t_tmp;
    .reg .u32 lw, lh, use_tan, use_occ, i_idx, j_idx, inside;
    .reg .u64 occ_addr;
    .reg .f32 xi, yi, xj, yj, num, den, x_int;
    .reg .pred p_out, p_rho, p_tan, p_occ, p_loop, p_cond1, p_cond2, p_toggle;

    mov.f32 out_u, 0f00000000;
    mov.f32 out_v, 0f00000000;
    mov.f32 out_w, 0f00000000;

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
    setp.ne.u32 p_out, inside, 0;
    @p_out ret;
SKIP_OCC:

    ld.global.f32 lim_rad, [params_ptr + 84];
    ld.global.f32 feath_rad, [params_ptr + 88];
    sub.f32 t, lim_rad, theta;
    div.approx.f32 t, t, feath_rad;
    max.f32 t, t, 0f00000000;
    min.f32 t, t, 0f3f800000;
    mul.f32 t_tmp, t, 0f40000000;
    sub.f32 t_tmp, 0f40400000, t_tmp;
    mul.f32 t_tmp, t, t_tmp;
    mul.f32 out_w, t, t_tmp;
    mov.f32 out_u, u;
    mov.f32 out_v, v;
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
    .reg .u32 p0, p1, rr, gg, bb, packed_out;
    .reg .pred p_oob, p_pano, p_corr, p_rad0, p_has0, p_has1, p_tot;
    .reg .f32 fx_col, fx_row, fw, fh, x, y, scale, aspect, corr, pano_f;
    .reg .f32 lon, lat, sin_lon, cos_lon, sin_lat, cos_lat;
    .reg .f32 px, py, rad, rad2, norm, th, th2, a_arg, tmp_f, sin_th, cos_th;
    .reg .f32 cx, cy, cz;
    .reg .f32 bfx, bfy, bfz, brx, bry, brz, bux, buy, buz, rx, ry, rz;
    .reg .f32 u0, v0, w0, u1, v1, w1, total;
    .reg .f32 sr, sg, sb, c_f;
    .reg .u32 ch;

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

    call.uni (u0, v0, w0), project_lens, (lens0_ptr, params_ptr, rx, ry, rz, occ0);
    call.uni (u1, v1, w1), project_lens, (lens1_ptr, params_ptr, rx, ry, rz, occ1);

    ld.global.u32 lw, [params_ptr + 72];
    ld.global.u32 lh, [params_ptr + 76];

    mov.f32 total, 0f00000000;
    mov.f32 sr, 0f00000000;
    mov.f32 sg, 0f00000000;
    mov.f32 sb, 0f00000000;

    setp.gt.f32 p_has0, w0, 0f00000000;
    @!p_has0 bra CHECK_LENS1;
    call.uni (p0), sample_bilinear, (src_ptr, u0, v0, lw, lh, 0);
    add.f32 total, total, w0;
    and.b32 ch, p0, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sr, c_f, w0, sr;
    shr.b32 ch, p0, 8; and.b32 ch, ch, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sg, c_f, w0, sg;
    shr.b32 ch, p0, 16; and.b32 ch, ch, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sb, c_f, w0, sb;

CHECK_LENS1:
    setp.gt.f32 p_has1, w1, 0f00000000;
    @!p_has1 bra BLEND_DONE;
    call.uni (p1), sample_bilinear, (src_ptr, u1, v1, lw, lh, 1);
    add.f32 total, total, w1;
    and.b32 ch, p1, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sr, c_f, w1, sr;
    shr.b32 ch, p1, 8; and.b32 ch, ch, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sg, c_f, w1, sg;
    shr.b32 ch, p1, 16; and.b32 ch, ch, 255; cvt.rn.f32.u32 c_f, ch; fma.rn.f32 sb, c_f, w1, sb;

BLEND_DONE:
    setp.gt.f32 p_tot, total, 0f00000000;
    @!p_tot bra BG_PIXEL;
    div.approx.f32 sr, sr, total;
    div.approx.f32 sg, sg, total;
    div.approx.f32 sb, sb, total;
    max.f32 sr, sr, 0f00000000; min.f32 sr, sr, 0f437f0000; cvt.rni.u32.f32 rr, sr;
    max.f32 sg, sg, 0f00000000; min.f32 sg, sg, 0f437f0000; cvt.rni.u32.f32 gg, sg;
    max.f32 sb, sb, 0f00000000; min.f32 sb, sb, 0f437f0000; cvt.rni.u32.f32 bb, sb;
    bra WRITE_OUT;

BG_PIXEL:
    mov.u32 rr, 13;
    mov.u32 gg, 17;
    mov.u32 bb, 22;

WRITE_OUT:
    shl.b32 gg, gg, 8;
    shl.b32 bb, bb, 16;
    or.b32 packed_out, rr, gg;
    or.b32 packed_out, packed_out, bb;
    or.b32 packed_out, packed_out, 0xff000000;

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
    uploaded_token: Option<u64>,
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

        let mut ctx: CuContext = ptr::null_mut();
        check_cu(
            unsafe { (api.cu_ctx_create)(&mut ctx, 0, dev) },
            "cuCtxCreate",
        )?;

        let mut module: CuModule = ptr::null_mut();
        let mut err_log = [0_u8; 4096];
        let mut opt_keys: [c_uint; 2] = [5, 6]; // CU_JIT_ERROR_LOG_BUFFER, CU_JIT_ERROR_LOG_BUFFER_SIZE_BYTES
        let mut opt_vals: [*mut c_void; 2] = [
            err_log.as_mut_ptr().cast(),
            err_log.len() as *mut c_void,
        ];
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
            let msg_len = err_log.iter().position(|&b| b == 0).unwrap_or(err_log.len());
            let jit_msg = String::from_utf8_lossy(&err_log[..msg_len]).trim().to_owned();
            unsafe {
                (api.cu_ctx_destroy)(ctx);
            }
            anyhow::bail!("Error CUDA en cuModuleLoadDataEx (código {load_res}): {jit_msg}");
        }

        let mut func: CuFunction = ptr::null_mut();
        if let Err(err) = check_cu(
            unsafe { (api.cu_module_get_function)(&mut func, module, b"osv_project\0".as_ptr().cast()) },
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
            uploaded_token: None,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn render_rgba(
        &mut self,
        frame: &RgbImage,
        frame_token: u64,
        params: &GpuParams,
    ) -> Result<Vec<u8>> {
        check_cu(
            unsafe { (self.api.cu_ctx_set_current)(self.ctx) },
            "cuCtxSetCurrent",
        )?;

        let src_bytes = frame.width() as usize * frame.height() as usize * 4;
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

        if self.uploaded_token != Some(frame_token) {
            let packed = rgb_to_packed_u32(frame);
            check_cu(
                unsafe {
                    (self.api.cu_memcpy_htod)(d_src_ptr, packed.as_ptr().cast(), src_bytes)
                },
                "cuMemcpyHtoD(src)",
            )?;
            self.uploaded_token = Some(frame_token);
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
        check_cu(unsafe { (self.api.cu_ctx_synchronize)() }, "cuCtxSynchronize")?;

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
            frame,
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
        assert_eq!(size_of::<GpuParams>(), 560);
    }

    #[test]
    fn gpu_backends_match_cpu_projection() {
        let clip = synthetic_clip();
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
                    feather_tenths_deg: 40,
                },
            ),
        ];

        let mut cpu = BackendEngine::new(ComputeBackend::Cpu);
        let mut wgpu = BackendEngine::new(ComputeBackend::Wgpu);
        let mut cuda = BackendEngine::new(ComputeBackend::Cuda);

        for (idx, (cam, opts)) in cases.iter().enumerate() {
            let ref_rgba = cpu.render_rgba(&clip, 1, *cam, Rotation::IDENTITY, *opts, 96, 54);
            if wgpu.active_kind() == ActiveBackendKind::Wgpu {
                let got = wgpu.render_rgba(&clip, 1, *cam, Rotation::IDENTITY, *opts, 96, 54);
                let max_diff = ref_rgba
                    .iter()
                    .zip(&got)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                assert!(max_diff <= 2, "wgpu case {idx} max_diff={max_diff}");
            }
            if cuda.active_kind() == ActiveBackendKind::Cuda {
                let got = cuda.render_rgba(&clip, 1, *cam, Rotation::IDENTITY, *opts, 96, 54);
                let max_diff = ref_rgba
                    .iter()
                    .zip(&got)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                assert!(max_diff <= 2, "cuda case {idx} max_diff={max_diff}");
            }
        }
    }
}
