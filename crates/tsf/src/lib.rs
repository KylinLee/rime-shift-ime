#![allow(non_snake_case)]

mod candidate_window;
mod composition_sink;
mod debug_log;
mod edit_session;
mod key_sink;
mod key_support;
mod key_trace_sink;
mod pending_input;
mod registration;
mod state;
mod text_edit_sink;
mod text_service;
#[cfg(debug_assertions)]
mod trace_recorder;
mod ui_actions;
mod ui_bridge;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{implement, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_NOINTERFACE, HINSTANCE, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::UI::TextServices::ITfTextInputProcessorEx;

use crate::text_service::TextService;

pub const CLSID_TEXTSERVICE: GUID = GUID::from_u128(0x6f0e3b10_5d7a_4b7e_9c2a_1f2d3e4a5b6c);
pub const GUID_PROFILE: GUID = GUID::from_u128(0x7a1f4c20_6e8b_4d9c_8a3b_2c4d5e6f7a8b);
pub const TEXTSERVICE_LANGID: u16 = 0x0804;
pub const TEXTSERVICE_DESCRIPTION: &str = "Rime Shift IME";

static DLL_INSTANCE: AtomicIsize = AtomicIsize::new(0);

pub fn module_instance() -> HINSTANCE {
    let cached = DLL_INSTANCE.load(Ordering::Acquire);
    if cached != 0 {
        return HINSTANCE(cached as *mut c_void);
    }

    let mut module = HMODULE::default();
    let module_address = module_instance as *const () as *const u16;
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if unsafe { GetModuleHandleExW(flags, windows::core::PCWSTR(module_address), &mut module) }.is_err() {
        return HINSTANCE::default();
    }

    DLL_INSTANCE.store(module.0 as isize, Ordering::Release);
    HINSTANCE(module.0)
}

pub fn module_path() -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let module = HMODULE(module_instance().0);
    let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
    if length == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length])))
}

#[implement(IClassFactory)]
struct ClassFactory;

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(&self, punkouter: Ref<IUnknown>, riid: *const GUID, ppvobject: *mut *mut c_void) -> Result<()> {
        if ppvobject.is_null() || riid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *ppvobject = std::ptr::null_mut();
        }
        if !punkouter.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }

        let requested_iid = unsafe { *riid };
        if requested_iid != IUnknown::IID
            && requested_iid != ITfTextInputProcessorEx::IID
            && requested_iid != windows::Win32::UI::TextServices::ITfTextInputProcessor::IID
        {
            return Err(E_NOINTERFACE.into());
        }

        let service: IUnknown = TextService::new().into();
        let pointer = if requested_iid == IUnknown::IID {
            service.into_raw()
        } else {
            let processor: ITfTextInputProcessorEx = service.cast()?;
            processor.into_raw()
        };
        unsafe {
            *ppvobject = pointer;
        }
        Ok(())
    }

    fn LockServer(&self, _flock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// # Safety
///
/// COM calls this export with valid `rclsid`, `riid`, and `ppvobject` pointers.
/// `ppvobject` must be writable and must remain valid for the duration of the call.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppvobject: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppvobject.is_null() {
        return E_INVALIDARG;
    }
    if unsafe { *rclsid } != CLSID_TEXTSERVICE {
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let factory: IClassFactory = ClassFactory.into();
    let requested_iid = unsafe { *riid };
    let pointer = if requested_iid == IClassFactory::IID {
        factory.into_raw()
    } else if requested_iid == IUnknown::IID {
        let unknown: IUnknown = match factory.cast() {
            Ok(unknown) => unknown,
            Err(_) => return E_NOINTERFACE,
        };
        if unknown.as_raw().is_null() {
            return E_NOINTERFACE;
        }
        unknown.into_raw()
    } else {
        return E_NOINTERFACE;
    };

    unsafe {
        *ppvobject = pointer;
    }
    S_OK
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    match registration::register_server() {
        Ok(()) => S_OK,
        Err(error) => {
            eprintln!("[rime-shift-ime] registration failed: {error}");
            error.code()
        }
    }
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    match registration::unregister_server() {
        Ok(()) => S_OK,
        Err(error) => {
            eprintln!("[rime-shift-ime] unregistration failed: {error}");
            error.code()
        }
    }
}
