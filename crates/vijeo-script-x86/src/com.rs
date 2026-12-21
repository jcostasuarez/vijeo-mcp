//! Raw COM bindings to `Vijeo-Frame\ScriptEngine.dll` (`PDSLValidate`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use serde::Serialize;
use windows::core::{s, BSTR, GUID, HRESULT, HSTRING, IUnknown, Interface};
use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL, E_POINTER, FreeLibrary, HMODULE, S_FALSE, S_OK, SysStringLen};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoUninitialize,
    IClassFactory, IConnectionPoint, IConnectionPointContainer,
};
use windows::Win32::System::Ole::{LoadTypeLibEx, REGKIND_NONE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW, SetDllDirectoryW,
};

use crate::tables::{ApiTables, BatchSymbols, TAG_TYPES};

/// Raw COM `BSTR` pointer (`*const u16`). Null represents an empty string.
type RawBstr = *const u16;

/// COM CLSID/IID set for a specific `ScriptEngine.dll` build.
///
/// Each Vijeo-Designer version (6.2.0, 6.2.9 SP9, 6.3.0, ...) generates fresh GUIDs for side-by-side
/// coexistence while keeping identical COM vtable layouts. We resolve the public GUIDs dynamically
/// from `ScriptEngine.dll`'s embedded TypeLib (`LoadTypeLibEx(..., REGKIND_NONE)`) and discover the
/// internal `IObjectMethodValidate2` IID via a known-build table plus MIDL `_i.c` sequence scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScriptEngineGuids {
    clsid_pdsl_validate: GUID,
    iid_script_validate: GUID,
    iid_script_validate_event: GUID,
    iid_object_method_validate: GUID,
    iid_object_method_validate2: GUID,
}

// Verified Vijeo-Designer 6.3 (`6.3.0.103`) GUIDs (default fallback when `frame_dir` is omitted).
const VD63_GUIDS: ScriptEngineGuids = ScriptEngineGuids {
    clsid_pdsl_validate: GUID::from_u128(0x79575a22_58cd_4980_890b_803e6b29ccea),
    iid_script_validate: GUID::from_u128(0x8890a1b1_c4a6_41c7_ad6b_44f7746c3d76),
    iid_script_validate_event: GUID::from_u128(0x9e100f5b_98f3_46f2_88f1_10fc2c1da2ca),
    iid_object_method_validate: GUID::from_u128(0xdf1bac2b_c11d_49b4_accc_128b4f933559),
    iid_object_method_validate2: GUID::from_u128(0xb134325e_cc50_4974_a437_2b41c0c04a7c),
};

// Verified Vijeo-Designer 6.2 SP9 (`6.2.9.36`) internal `IObjectMethodValidate` -> `IObjectMethodValidate2` pair.
const VD62_SP9_IID_OBJECT_METHOD_VALIDATE: GUID = GUID::from_u128(0x776a525d_371a_428c_a193_56fe598d4b42);
const VD62_SP9_IID_OBJECT_METHOD_VALIDATE2: GUID = GUID::from_u128(0x475b3b25_b91b_4b07_b42b_b17be9ff4461);

fn guid_to_le_bytes(g: &GUID) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&g.data1.to_le_bytes());
    out[4..6].copy_from_slice(&g.data2.to_le_bytes());
    out[6..8].copy_from_slice(&g.data3.to_le_bytes());
    out[8..16].copy_from_slice(&g.data4);
    out
}

fn guid_from_le_bytes(b: &[u8]) -> GUID {
    GUID::from_values(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    )
}

/// Locates the internal (non-TypeLib) `IID_IObjectMethodValidate2` in `ScriptEngine.dll`.
///
/// MIDL emits `_i.c` interface IIDs in IDL declaration order:
/// `[IID_IScriptValidate, IID_IScriptValidateEvent, IID_IObjectMethodValidate, IID_IObjectMethodValidate2]`.
fn find_object_method_validate2_iid(
    dll_path: &Path,
    iid_script_validate: GUID,
    iid_script_validate_event: GUID,
    iid_object_method_validate: GUID,
) -> GUID {
    if iid_object_method_validate == VD63_GUIDS.iid_object_method_validate {
        return VD63_GUIDS.iid_object_method_validate2;
    }
    if iid_object_method_validate == VD62_SP9_IID_OBJECT_METHOD_VALIDATE {
        return VD62_SP9_IID_OBJECT_METHOD_VALIDATE2;
    }
    if let Ok(bytes) = std::fs::read(dll_path) {
        let mut prefix = [0u8; 48];
        prefix[0..16].copy_from_slice(&guid_to_le_bytes(&iid_script_validate));
        prefix[16..32].copy_from_slice(&guid_to_le_bytes(&iid_script_validate_event));
        prefix[32..48].copy_from_slice(&guid_to_le_bytes(&iid_object_method_validate));
        if let Some(pos) = bytes.windows(48).position(|w| w == prefix) {
            if let Some(next) = bytes.get(pos + 48..pos + 64) {
                return guid_from_le_bytes(next);
            }
        }
    }
    VD63_GUIDS.iid_object_method_validate2
}

/// Resolves the `ScriptEngine.dll` COM GUIDs from its embedded TypeLib (without mutating the registry).
fn resolve_guids(dll_path: &Path) -> ScriptEngineGuids {
    let path_h = HSTRING::from(dll_path.as_os_str());
    let Ok(tlb) = (unsafe { LoadTypeLibEx(&path_h, REGKIND_NONE) }) else {
        return VD63_GUIDS;
    };

    let mut clsid_pdsl_validate = None;
    let mut iid_script_validate = None;
    let mut iid_script_validate_event = None;
    let mut iid_object_method_validate = None;

    let count = unsafe { tlb.GetTypeInfoCount() };
    for i in 0..count {
        let Ok(ti) = (unsafe { tlb.GetTypeInfo(i) }) else { continue };
        let mut name = BSTR::new();
        let doc_ok = unsafe { ti.GetDocumentation(-1, Some(&mut name), None, ptr::null_mut(), None) }.is_ok();
        if !doc_ok {
            continue;
        }
        let Ok(ta_ptr) = (unsafe { ti.GetTypeAttr() }) else { continue };
        let guid = unsafe { (*ta_ptr).guid };
        unsafe { ti.ReleaseTypeAttr(ta_ptr) };

        match name.to_string().as_str() {
            "PDSLValidate" => clsid_pdsl_validate = Some(guid),
            "IScriptValidate" => iid_script_validate = Some(guid),
            "IScriptValidateEvent" => iid_script_validate_event = Some(guid),
            "IObjectMethodValidate" => iid_object_method_validate = Some(guid),
            _ => {}
        }
    }

    if let (Some(clsid), Some(iv), Some(ie), Some(iomv)) = (
        clsid_pdsl_validate,
        iid_script_validate,
        iid_script_validate_event,
        iid_object_method_validate,
    ) {
        let iomv2 = find_object_method_validate2_iid(dll_path, iv, ie, iomv);
        ScriptEngineGuids {
            clsid_pdsl_validate: clsid,
            iid_script_validate: iv,
            iid_script_validate_event: ie,
            iid_object_method_validate: iomv,
            iid_object_method_validate2: iomv2,
        }
    } else {
        VD63_GUIDS
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScriptMessage {
    pub code: i32,
    pub line: i32,
    pub column: i32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompileResult {
    pub hresult: i32,
    pub compiled: Option<String>,
    pub errors: Vec<ScriptMessage>,
    pub warnings: Vec<ScriptMessage>,
}

// ---------------------------------------------------------------------------
// BSTR and optional debug logging helpers
// ---------------------------------------------------------------------------

fn log_path() -> Option<&'static PathBuf> {
    static LOG: OnceLock<Option<PathBuf>> = OnceLock::new();
    LOG.get_or_init(|| {
        std::env::var_os("VIJEO_MCP_SCRIPT_LOG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
    .as_ref()
}

pub fn trace_log(hr: HRESULT, what: &str) -> HRESULT {
    if let Some(path) = log_path() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = write!(f, "{what} -> {}\r\n", hr.0);
        }
    }
    hr
}

/// Read a caller-owned `RawBstr` without taking ownership or freeing it.
unsafe fn read_bstr(b: RawBstr) -> String {
    if b.is_null() {
        return String::new();
    }
    let borrowed = std::mem::ManuallyDrop::new(unsafe { BSTR::from_raw(b) });
    let len = unsafe { SysStringLen(&borrowed) } as usize;
    if len == 0 {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(b, len) };
    String::from_utf16_lossy(slice)
}

/// Allocate a new COM `BSTR` owned by the caller/out-param receiver.
fn alloc_bstr(s: &str) -> RawBstr {
    BSTR::from(s).into_raw()
}

/// Free a COM `BSTR` returned by an out-param.
unsafe fn free_bstr(b: RawBstr) {
    if !b.is_null() {
        drop(unsafe { BSTR::from_raw(b) });
    }
}

unsafe fn write_bstr_out(out: *mut RawBstr, s: &str) {
    if !out.is_null() {
        unsafe { *out = alloc_bstr(s) };
    }
}

unsafe fn write_i32_out(out: *mut i32, v: i32) {
    if !out.is_null() {
        unsafe { *out = v };
    }
}

// ---------------------------------------------------------------------------
// Outgoing interface: IScriptValidate ({8890a1b1-c4a6-41c7-ad6b-44f7746c3d76})
// ---------------------------------------------------------------------------

#[repr(C)]
struct IScriptValidateVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    validate: unsafe extern "system" fn(
        this: *mut c_void,
        src: RawBstr,
        mode: i16,
        validator: *mut c_void,
        o1: *mut i32,
        s1: *mut RawBstr,
        compiled: *mut RawBstr,
        s3: *mut RawBstr,
        s4: *mut RawBstr,
        b1: *mut i32,
        b2: *mut i32,
        a11: u16,
    ) -> HRESULT,
}

#[repr(C)]
struct IScriptValidateRaw {
    vtbl: *const IScriptValidateVtbl,
}

// ---------------------------------------------------------------------------
// Callback 1: IScriptValidateEvent ({9e100f5b-98f3-46f2-88f1-10fc2c1da2ca})
// ---------------------------------------------------------------------------

#[repr(C)]
struct IScriptValidateEventVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    report_error: unsafe extern "system" fn(*mut c_void, i32, i32, i32, RawBstr, i32, RawBstr) -> HRESULT,
    report_warning: unsafe extern "system" fn(*mut c_void, i32, i32, i32, RawBstr, i32, RawBstr) -> HRESULT,
}

#[repr(C)]
struct SinkCom {
    vtbl: *const IScriptValidateEventVtbl,
    refs: AtomicU32,
    iid_event: GUID,
    errors: RefCell<Vec<ScriptMessage>>,
    warnings: RefCell<Vec<ScriptMessage>>,
}

static SINK_VTBL: IScriptValidateEventVtbl = IScriptValidateEventVtbl {
    query_interface: sink_qi,
    add_ref: sink_add_ref,
    release: sink_release,
    report_error: sink_report_error,
    report_warning: sink_report_warning,
};

impl SinkCom {
    fn new(iid_event: GUID) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &SINK_VTBL,
            refs: AtomicU32::new(1),
            iid_event,
            errors: RefCell::new(Vec::new()),
            warnings: RefCell::new(Vec::new()),
        }))
    }
}

unsafe extern "system" fn sink_qi(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *ppv = null_mut() };
        return E_NOINTERFACE;
    }
    let me = unsafe { &*(this as *const SinkCom) };
    let iid = unsafe { *riid };
    if iid == IUnknown::IID || iid == me.iid_event {
        unsafe { sink_add_ref(this) };
        unsafe { *ppv = this };
        S_OK
    } else {
        unsafe { *ppv = null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn sink_add_ref(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SinkCom) };
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn sink_release(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SinkCom) };
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut SinkCom)) };
    }
    prev - 1
}

unsafe extern "system" fn sink_report_error(
    this: *mut c_void,
    code: i32,
    line: i32,
    column: i32,
    msg: RawBstr,
    _d: i32,
    _e: RawBstr,
) -> HRESULT {
    let me = unsafe { &*(this as *const SinkCom) };
    me.errors.borrow_mut().push(ScriptMessage {
        code,
        line,
        column,
        message: unsafe { read_bstr(msg) },
    });
    S_OK
}

unsafe extern "system" fn sink_report_warning(
    this: *mut c_void,
    code: i32,
    line: i32,
    column: i32,
    msg: RawBstr,
    _d: i32,
    _e: RawBstr,
) -> HRESULT {
    let me = unsafe { &*(this as *const SinkCom) };
    me.warnings.borrow_mut().push(ScriptMessage {
        code,
        line,
        column,
        message: unsafe { read_bstr(msg) },
    });
    S_OK
}

// ---------------------------------------------------------------------------
// Callback 2 & 3: IObjectMethodValidate (24 slots) + IObjectMethodValidate2 (+3)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IObjectMethodValidate2Vtbl {
    // IUnknown (slots 0..2)
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // IObjectMethodValidate (slots 3..26)
    initialize: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> HRESULT,
    is_object: unsafe extern "system" fn(*mut c_void, RawBstr, *mut RawBstr) -> HRESULT,
    is_tag: unsafe extern "system" fn(*mut c_void, RawBstr, *mut RawBstr, *mut i32, *mut i32, *mut i32, *mut i32) -> HRESULT,
    get_object_names: unsafe extern "system" fn(*mut c_void, RawBstr, *mut *mut RawBstr, *mut i32) -> HRESULT,
    get_func_signature: unsafe extern "system" fn(*mut c_void, RawBstr, RawBstr, *mut *mut RawBstr, *mut i32) -> HRESULT,
    get_type_field_method_names:
        unsafe extern "system" fn(*mut c_void, RawBstr, *mut *mut c_void, *mut *mut c_void, *mut *mut c_void, *mut i32, *mut i32, *mut i32) -> HRESULT,
    is_field: unsafe extern "system" fn(*mut c_void, RawBstr, RawBstr, *mut RawBstr) -> HRESULT,
    add_objects: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    add_tags: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    add_methods: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    add_fields: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    remove_methods: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    remove_fields: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    remove_objects: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> HRESULT,
    remove_tags: unsafe extern "system" fn(*mut c_void, *mut c_void, i32) -> HRESULT,
    remove_all: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    is_subclass: unsafe extern "system" fn(*mut c_void, RawBstr, RawBstr) -> HRESULT,
    get_target_name: unsafe extern "system" fn(*mut c_void, *mut RawBstr) -> HRESULT,
    get_cg_panel_name: unsafe extern "system" fn(*mut c_void, *mut RawBstr) -> HRESULT,
    set_global_update_lock: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
    get_tag_type: unsafe extern "system" fn(*mut c_void, RawBstr, *mut i16) -> HRESULT,
    is_tag_method: unsafe extern "system" fn(*mut c_void, RawBstr) -> HRESULT,
    get_build_target_name: unsafe extern "system" fn(*mut c_void, RawBstr, *mut RawBstr) -> HRESULT,
    is_tag_type: unsafe extern "system" fn(*mut c_void, RawBstr) -> HRESULT,
    // IObjectMethodValidate2 (slots 27..29)
    ext27: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> HRESULT,
    ext28: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    ext29: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct ValidatorCom {
    vtbl: *const IObjectMethodValidate2Vtbl,
    refs: AtomicU32,
    iid_validate: GUID,
    iid_validate2: GUID,
    tables: *const ApiTables,
    symbols: BatchSymbols,
}

static VALIDATOR_VTBL: IObjectMethodValidate2Vtbl = IObjectMethodValidate2Vtbl {
    query_interface: val_qi,
    add_ref: val_add_ref,
    release: val_release,
    initialize: val_initialize,
    is_object: val_is_object,
    is_tag: val_is_tag,
    get_object_names: val_get_object_names,
    get_func_signature: val_get_func_signature,
    get_type_field_method_names: val_get_type_field_method_names,
    is_field: val_is_field,
    add_objects: val_stub_3,
    add_tags: val_stub_3,
    add_methods: val_stub_3,
    add_fields: val_stub_3,
    remove_methods: val_stub_3,
    remove_fields: val_stub_3,
    remove_objects: val_stub_3,
    remove_tags: val_remove_tags,
    remove_all: val_remove_all,
    is_subclass: val_is_subclass,
    get_target_name: val_get_target_name,
    get_cg_panel_name: val_get_cg_panel_name,
    set_global_update_lock: val_set_global_update_lock,
    get_tag_type: val_get_tag_type,
    is_tag_method: val_is_tag_method,
    get_build_target_name: val_get_build_target_name,
    is_tag_type: val_is_tag_type,
    ext27: val_ext27,
    ext28: val_ext28,
    ext29: val_ext29,
};

impl ValidatorCom {
    /// Creates a COM validator. Caller must ensure `tables` outlives this COM object.
    fn new(guids: &ScriptEngineGuids, tables: &ApiTables, symbols: BatchSymbols) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &VALIDATOR_VTBL,
            refs: AtomicU32::new(1),
            iid_validate: guids.iid_object_method_validate,
            iid_validate2: guids.iid_object_method_validate2,
            tables: tables as *const ApiTables,
            symbols,
        }))
    }
}

unsafe extern "system" fn val_qi(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *ppv = null_mut() };
        return E_NOINTERFACE;
    }
    let me = unsafe { &*(this as *const ValidatorCom) };
    let iid = unsafe { *riid };
    if iid == IUnknown::IID || iid == me.iid_validate || iid == me.iid_validate2 {
        unsafe { val_add_ref(this) };
        unsafe { *ppv = this };
        S_OK
    } else {
        unsafe { *ppv = null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn val_add_ref(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const ValidatorCom) };
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn val_release(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut ValidatorCom)) };
    }
    prev - 1
}

unsafe extern "system" fn val_initialize(
    _this: *mut c_void,
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
    _d: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn val_is_object(this: *mut c_void, name: RawBstr, ty: *mut RawBstr) -> HRESULT {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let name_s = unsafe { read_bstr(name) };
    if let Some(t) = me.symbols.objects.get(&name_s) {
        unsafe { write_bstr_out(ty, t) };
        trace_log(S_OK, &format!("IsObject({name_s})"))
    } else {
        unsafe { write_bstr_out(ty, "") };
        trace_log(S_FALSE, &format!("IsObject({name_s})"))
    }
}

unsafe extern "system" fn val_is_tag(
    this: *mut c_void,
    name: RawBstr,
    ty: *mut RawBstr,
    indirect: *mut i32,
    accessible: *mut i32,
    system: *mut i32,
    in_folder: *mut i32,
) -> HRESULT {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let name_s = unsafe { read_bstr(name) };
    unsafe {
        write_i32_out(indirect, 0);
        write_i32_out(system, i32::from(name_s.starts_with('_')));
    }
    if let Some(t) = me.symbols.tags.get(&name_s) {
        unsafe {
            write_bstr_out(ty, t);
            write_i32_out(accessible, 1);
            write_i32_out(in_folder, i32::from(name_s.find('.').is_some_and(|i| i > 0)));
        }
        return trace_log(S_OK, &format!("IsTag({name_s})={t}"));
    }
    unsafe {
        write_i32_out(accessible, 0);
        write_i32_out(in_folder, 0);
    }
    if me.symbols.folders.contains(&name_s) {
        unsafe { write_bstr_out(ty, "LFolder") };
        return trace_log(S_OK, &format!("IsTag({name_s})=LFolder"));
    }
    unsafe { write_bstr_out(ty, "") };
    trace_log(S_FALSE, &format!("IsTag({name_s})"))
}

unsafe extern "system" fn val_get_object_names(
    _this: *mut c_void,
    t: RawBstr,
    names: *mut *mut RawBstr,
    n: *mut i32,
) -> HRESULT {
    let t_s = unsafe { read_bstr(t) };
    unsafe {
        write_i32_out(n, 0);
        if !names.is_null() {
            *names = null_mut();
        }
    }
    trace_log(S_FALSE, &format!("GetObjectNames({t_s})"))
}

unsafe extern "system" fn val_get_func_signature(
    this: *mut c_void,
    t: RawBstr,
    m: RawBstr,
    sigs: *mut *mut RawBstr,
    n: *mut i32,
) -> HRESULT {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let tables = unsafe { &*me.tables };
    let t_s = unsafe { read_bstr(t) };
    let m_s = unsafe { read_bstr(m) };
    let Some(list) = tables.sigs.get(&t_s).and_then(|mm| mm.get(&m_s)) else {
        return trace_log(S_FALSE, &format!("GetFuncSignature({t_s}, {m_s})"));
    };
    let _ = trace_log(S_OK, &format!("GetFuncSignature({t_s}, {m_s})={}", list.join("|")));
    if !sigs.is_null() && !n.is_null() {
        let bytes = std::mem::size_of::<RawBstr>() * list.len();
        let arr = unsafe { CoTaskMemAlloc(bytes) } as *mut RawBstr;
        if !arr.is_null() {
            for (i, sig) in list.iter().enumerate() {
                unsafe { *arr.add(i) = alloc_bstr(sig) };
            }
            unsafe {
                *sigs = arr;
                *n = list.len() as i32;
            }
        }
    }
    S_OK
}

unsafe extern "system" fn val_get_type_field_method_names(
    _this: *mut c_void,
    t: RawBstr,
    f: *mut *mut c_void,
    m: *mut *mut c_void,
    p: *mut *mut c_void,
    nf: *mut i32,
    nm: *mut i32,
    np: *mut i32,
) -> HRESULT {
    let t_s = unsafe { read_bstr(t) };
    unsafe {
        for q in [f, m, p] {
            if !q.is_null() {
                *q = null_mut();
            }
        }
        write_i32_out(nf, 0);
        write_i32_out(nm, 0);
        write_i32_out(np, 0);
    }
    trace_log(S_FALSE, &format!("GetTypeFieldMethodNames({t_s})"))
}

unsafe extern "system" fn val_is_field(
    this: *mut c_void,
    t: RawBstr,
    f: RawBstr,
    ty: *mut RawBstr,
) -> HRESULT {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let tables = unsafe { &*me.tables };
    let t_s = unsafe { read_bstr(t) };
    let f_s = unsafe { read_bstr(f) };
    if let Some(ft) = tables.fields.get(&t_s).and_then(|ff| ff.get(&f_s)) {
        unsafe { write_bstr_out(ty, ft) };
        return trace_log(S_OK, &format!("IsField({t_s}, {f_s})={ft}"));
    }
    if t_s == "LSys" && f_s.starts_with("INFO_") {
        unsafe { write_bstr_out(ty, "I") };
        return trace_log(S_OK, &format!("IsField({t_s}, {f_s})=I"));
    }
    unsafe { write_bstr_out(ty, "") };
    trace_log(S_FALSE, &format!("IsField({t_s}, {f_s})"))
}

unsafe extern "system" fn val_stub_3(_this: *mut c_void, _a: *mut c_void, _b: *mut c_void, _n: i32) -> HRESULT {
    S_OK
}

unsafe extern "system" fn val_remove_tags(_this: *mut c_void, _a: *mut c_void, _n: i32) -> HRESULT {
    S_OK
}

unsafe extern "system" fn val_remove_all(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "system" fn val_is_subclass(_this: *mut c_void, a: RawBstr, b: RawBstr) -> HRESULT {
    let a_s = unsafe { read_bstr(a) };
    let b_s = unsafe { read_bstr(b) };
    trace_log(S_FALSE, &format!("IsSubclass({a_s}, {b_s})"))
}

unsafe extern "system" fn val_get_target_name(_this: *mut c_void, name: *mut RawBstr) -> HRESULT {
    unsafe { write_bstr_out(name, "Target1") };
    S_OK
}

unsafe extern "system" fn val_get_cg_panel_name(_this: *mut c_void, name: *mut RawBstr) -> HRESULT {
    unsafe { write_bstr_out(name, "Panel1") };
    S_OK
}

unsafe extern "system" fn val_set_global_update_lock(_this: *mut c_void, _l: i32) -> HRESULT {
    S_OK
}

unsafe extern "system" fn val_get_tag_type(_this: *mut c_void, name: RawBstr, t: *mut i16) -> HRESULT {
    let name_s = unsafe { read_bstr(name) };
    if !t.is_null() {
        unsafe { *t = 0 };
    }
    trace_log(S_FALSE, &format!("GetTagType({name_s})"))
}

unsafe extern "system" fn val_is_tag_method(this: *mut c_void, m: RawBstr) -> HRESULT {
    let me = unsafe { &*(this as *const ValidatorCom) };
    let tables = unsafe { &*me.tables };
    let m_s = unsafe { read_bstr(m) };
    for t in TAG_TYPES {
        if tables.sigs.get(*t).is_some_and(|mm| mm.contains_key(&m_s)) {
            return trace_log(S_OK, &format!("IsTagMethod({m_s})"));
        }
    }
    trace_log(S_FALSE, &format!("IsTagMethod({m_s})"))
}

unsafe extern "system" fn val_get_build_target_name(_this: *mut c_void, a: RawBstr, b: *mut RawBstr) -> HRESULT {
    let a_s = unsafe { read_bstr(a) };
    unsafe { write_bstr_out(b, &a_s) };
    S_OK
}

unsafe extern "system" fn val_is_tag_type(_this: *mut c_void, t: RawBstr) -> HRESULT {
    let t_s = unsafe { read_bstr(t) };
    trace_log(S_FALSE, &format!("IsTagType({t_s})"))
}

unsafe extern "system" fn val_ext27(
    _this: *mut c_void,
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

/// Must return non-zero (`1`) so ScriptEngine registers local variables!
unsafe extern "system" fn val_ext28(_this: *mut c_void) -> HRESULT {
    HRESULT(1)
}

unsafe extern "system" fn val_ext29(_this: *mut c_void, _v: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// High-level Engine wrapper
// ---------------------------------------------------------------------------

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

type DllGetClassObjectFn =
    unsafe extern "system" fn(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT;

struct DllGuard(HMODULE);

impl Drop for DllGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

pub struct ScriptEngine {
    guids: ScriptEngineGuids,
    validate: *mut IScriptValidateRaw,
    cp: IConnectionPoint,
    _unk: IUnknown,
    // Released AFTER COM interfaces and BEFORE CoUninitialize.
    _dll: Option<DllGuard>,
    // Dropped last so all COM interface pointers are released before CoUninitialize.
    _com: ComGuard,
}

impl ScriptEngine {
    /// Initializes COM and instantiates `PDSLValidate`.
    ///
    /// When `frame_dir` is provided and contains `ScriptEngine.dll`, resolves its COM GUIDs from
    /// its embedded TypeLib and loads that exact DLL in-process via `DllGetClassObject` (allowing
    /// side-by-side Vijeo versions such as 6.2/6.2.9/6.3/6.4 without colliding on the machine's
    /// global COM registry entry), falling back to `CoCreateInstance` if direct loading fails.
    pub fn init(frame_dir: Option<&Path>) -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(format!("CoInitializeEx failed: 0x{:08x}", hr.0 as u32));
        }
        let com = ComGuard;
        let guids = frame_dir
            .map(|d| d.join("ScriptEngine.dll"))
            .filter(|p| p.is_file())
            .map(|p| resolve_guids(&p))
            .unwrap_or(VD63_GUIDS);
        let (dll, unk, validate, cp) = Self::create_inner(frame_dir, &guids)?;
        Ok(Self {
            guids,
            validate,
            cp,
            _unk: unk,
            _dll: dll,
            _com: com,
        })
    }

    fn create_from_frame_dir(frame_dir: &Path, guids: &ScriptEngineGuids) -> Result<(DllGuard, IUnknown), String> {
        let dll_path = frame_dir.join("ScriptEngine.dll");
        if !dll_path.is_file() {
            return Err(format!("{} not found", dll_path.display()));
        }
        let dir_h = HSTRING::from(frame_dir.as_os_str());
        let _ = unsafe { SetDllDirectoryW(&dir_h) };
        let dll_h = HSTRING::from(dll_path.as_os_str());
        let hmod = unsafe { LoadLibraryExW(&dll_h, None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map_err(|e| format!("LoadLibraryExW({}) failed: {e}", dll_path.display()))?;
        let guard = DllGuard(hmod);

        let proc = unsafe { GetProcAddress(hmod, s!("DllGetClassObject")) }
            .ok_or_else(|| format!("DllGetClassObject export not found in {}", dll_path.display()))?;
        let get_class_object: DllGetClassObjectFn = unsafe { std::mem::transmute(proc) };

        let mut raw_factory: *mut c_void = null_mut();
        let hr = unsafe { get_class_object(&guids.clsid_pdsl_validate, &IClassFactory::IID, &mut raw_factory) };
        if hr.is_err() || raw_factory.is_null() {
            return Err(format!("DllGetClassObject(PDSLValidate) failed: 0x{:08x}", hr.0 as u32));
        }
        let factory = unsafe { IClassFactory::from_raw(raw_factory) };
        let unk: IUnknown = unsafe { factory.CreateInstance(None) }
            .map_err(|e| format!("IClassFactory::CreateInstance(PDSLValidate) failed: {e}"))?;
        let _ = trace_log(S_OK, &format!("loaded directly from {}", dll_path.display()));
        Ok((guard, unk))
    }

    fn create_inner(
        frame_dir: Option<&Path>,
        guids: &ScriptEngineGuids,
    ) -> Result<(Option<DllGuard>, IUnknown, *mut IScriptValidateRaw, IConnectionPoint), String> {
        let (dll, unk) = match frame_dir {
            Some(dir) => match Self::create_from_frame_dir(dir, guids) {
                Ok((g, u)) => (Some(g), u),
                Err(direct_err) => {
                    let _ = trace_log(S_FALSE, &format!("direct ScriptEngine.dll load failed ({direct_err}); falling back to CoCreateInstance"));
                    let u: IUnknown = unsafe { CoCreateInstance(&guids.clsid_pdsl_validate, None, CLSCTX_INPROC_SERVER) }
                        .map_err(|e| format!("direct load failed ({direct_err}); CoCreateInstance(PDSLValidate) failed: {e}"))?;
                    (None, u)
                }
            },
            None => {
                let u: IUnknown = unsafe { CoCreateInstance(&guids.clsid_pdsl_validate, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| format!("CoCreateInstance(PDSLValidate) failed: {e}"))?;
                (None, u)
            }
        };

        let mut raw_validate: *mut c_void = null_mut();
        let hr = unsafe { unk.query(&guids.iid_script_validate, &mut raw_validate) };
        if hr.is_err() || raw_validate.is_null() {
            return Err(format!("QueryInterface(IScriptValidate) failed: 0x{:08x}", hr.0 as u32));
        }

        let cpc: IConnectionPointContainer = unk.cast().map_err(|e| {
            unsafe {
                let vtbl = &*(*(raw_validate as *mut IScriptValidateRaw)).vtbl;
                (vtbl.release)(raw_validate);
            }
            format!("QueryInterface(IConnectionPointContainer) failed: {e}")
        })?;

        let cp = unsafe { cpc.FindConnectionPoint(&guids.iid_script_validate_event) }.map_err(|e| {
            unsafe {
                let vtbl = &*(*(raw_validate as *mut IScriptValidateRaw)).vtbl;
                (vtbl.release)(raw_validate);
            }
            format!("FindConnectionPoint(IScriptValidateEvent) failed: {e}")
        })?;

        Ok((dll, unk, raw_validate as *mut IScriptValidateRaw, cp))
    }

    pub fn compile_batch(
        &self,
        tables: &ApiTables,
        symbols: BatchSymbols,
        scripts: &[String],
    ) -> Result<Vec<CompileResult>, String> {
        let validator = ValidatorCom::new(&self.guids, tables, symbols);
        let mut results = Vec::with_capacity(scripts.len());

        let outcome: Result<(), String> = (|| {
            for raw_src in scripts {
                // Vijeo compiles source with a trailing CRLF (verified against corpus).
                let normalized = format!("{}\r\n", raw_src.replace("\r\n", "\n").replace('\n', "\r\n"));
                let _ = trace_log(S_OK, &format!("=== {}", normalized.replace("\r\n", "\\n")));

                let sink = SinkCom::new(self.guids.iid_script_validate_event);
                // Borrow `sink` as `&IUnknown` without transferring our owning reference.
                let sink_borrowed = std::mem::ManuallyDrop::new(unsafe { IUnknown::from_raw(sink as *mut c_void) });
                let cookie = unsafe { self.cp.Advise(&*sink_borrowed) }
                    .map_err(|e| {
                        unsafe { sink_release(sink as *mut c_void) };
                        format!("IConnectionPoint::Advise failed: {e}")
                    })?;

                let src_bstr = alloc_bstr(&normalized);
                let mut o1: i32 = 0;
                let mut s1: RawBstr = ptr::null();
                let mut compiled: RawBstr = ptr::null();
                let mut s3: RawBstr = ptr::null();
                let mut s4: RawBstr = ptr::null();
                let mut b1: i32 = 0;
                let mut b2: i32 = 0;

                let hr = unsafe {
                    let vtbl = &*(*self.validate).vtbl;
                    (vtbl.validate)(
                        self.validate as *mut c_void,
                        src_bstr,
                        0,
                        validator as *mut c_void,
                        &mut o1,
                        &mut s1,
                        &mut compiled,
                        &mut s3,
                        &mut s4,
                        &mut b1,
                        &mut b2,
                        0,
                    )
                };

                unsafe { free_bstr(src_bstr) };
                let _ = unsafe { self.cp.Unadvise(cookie) };

                let errors = unsafe { (*sink).errors.borrow().clone() };
                let warnings = unsafe { (*sink).warnings.borrow().clone() };
                let compiled_str = if hr.0 == 0 && !compiled.is_null() && errors.is_empty() {
                    Some(unsafe { read_bstr(compiled) })
                } else {
                    None
                };

                unsafe {
                    free_bstr(s1);
                    free_bstr(compiled);
                    free_bstr(s3);
                    free_bstr(s4);
                    sink_release(sink as *mut c_void);
                }

                results.push(CompileResult {
                    hresult: hr.0,
                    compiled: compiled_str,
                    errors,
                    warnings,
                });
            }
            Ok(())
        })();

        unsafe { val_release(validator as *mut c_void) };
        outcome?;
        Ok(results)
    }
}

impl Drop for ScriptEngine {
    fn drop(&mut self) {
        if !self.validate.is_null() {
            unsafe {
                let vtbl = &*(*self.validate).vtbl;
                (vtbl.release)(self.validate as *mut c_void);
            }
            self.validate = null_mut();
        }
    }
}
