use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::TextServices::ITfTextInputProcessorEx;

const CLSID_TEXTSERVICE: GUID = GUID::from_u128(0x6f0e3b10_5d7a_4b7e_9c2a_1f2d3e4a5b6c);

fn main() {
    if let Err(error) = run() {
        eprintln!("tsf-smoke failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    let dll_path = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("dist")
            .join("rime_shift_ime_tsf.dll")
    });
    let path_utf16: Vec<u16> = dll_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let module: HMODULE = unsafe { LoadLibraryW(PCWSTR(path_utf16.as_ptr()))? };
    let result = smoke_test(module);
    unsafe {
        let _ = FreeLibrary(module);
    }
    result
}

fn smoke_test(module: HMODULE) -> windows::core::Result<()> {
    let function = unsafe { GetProcAddress(module, PCSTR(c"DllGetClassObject".as_ptr().cast())) };
    let Some(function) = function else {
        return Err(windows::core::Error::from_thread());
    };
    let get_class_object: unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT =
        unsafe { std::mem::transmute(function) };

    let mut factory_pointer: *mut c_void = std::ptr::null_mut();
    let result = unsafe { get_class_object(&CLSID_TEXTSERVICE, &IClassFactory::IID, &mut factory_pointer) };
    if result.0 < 0 {
        return Err(windows::core::Error::from_hresult(result));
    }
    if factory_pointer.is_null() {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_POINTER,
            "class factory pointer is null",
        ));
    }

    let factory = unsafe { IClassFactory::from_raw(factory_pointer) };
    let _processor: ITfTextInputProcessorEx = unsafe { factory.CreateInstance(None)? };
    println!("tsf-smoke: class factory and ITfTextInputProcessorEx creation succeeded");
    Ok(())
}
