use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{Result, GUID, PCWSTR};
use windows::Win32::Foundation::{E_FAIL, WIN32_ERROR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT, KEY_WRITE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, ITfCategoryMgr, ITfInputProcessorProfiles,
    GUID_TFCAT_CATEGORY_OF_TIP, GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT, GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIP_KEYBOARD,
};

use crate::{CLSID_TEXTSERVICE, GUID_PROFILE, TEXTSERVICE_DESCRIPTION, TEXTSERVICE_LANGID};

pub fn register_server() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let module_path =
        crate::module_path().ok_or_else(|| windows::core::Error::new(E_FAIL, "cannot locate TSF module path"))?;
    let module_utf16: Vec<u16> = module_path.as_os_str().encode_wide().collect();

    register_com_class(&module_path)?;
    register_profiles(&module_utf16)?;
    register_categories()?;
    Ok(())
}

pub fn unregister_server() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    unregister_categories();
    unregister_profiles();
    unregister_com_class();
    Ok(())
}

fn register_com_class(module_path: &Path) -> Result<()> {
    let clsid_key = format!("CLSID\\{}", guid_to_string(&CLSID_TEXTSERVICE));
    let clsid_key_utf16: Vec<u16> = encode_wide_with_nul(&clsid_key);
    let description_utf16 = encode_wide_with_nul(TEXTSERVICE_DESCRIPTION);
    let module_utf16 = encode_wide_with_nul(&module_path.to_string_lossy());
    let threading_model = encode_wide_with_nul("Apartment");

    let mut class_key = HKEY::default();
    check_win32(unsafe {
        RegCreateKeyExW(
            HKEY_CLASSES_ROOT,
            PCWSTR(clsid_key_utf16.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut class_key,
            None,
        )
    })?;

    let result = (|| -> Result<()> {
        set_registry_string(class_key, None, &description_utf16)?;

        let mut inproc_key = HKEY::default();
        check_win32(unsafe {
            RegCreateKeyExW(
                class_key,
                windows::core::w!("InProcServer32"),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut inproc_key,
                None,
            )
        })?;

        let inproc_result = (|| -> Result<()> {
            set_registry_string(inproc_key, None, &module_utf16)?;
            set_registry_string(inproc_key, Some(windows::core::w!("ThreadingModel")), &threading_model)?;
            Ok(())
        })();
        unsafe {
            let _ = RegCloseKey(inproc_key);
        }
        inproc_result
    })();

    unsafe {
        let _ = RegCloseKey(class_key);
    }
    result
}

fn unregister_com_class() {
    let clsid_key = format!("CLSID\\{}", guid_to_string(&CLSID_TEXTSERVICE));
    let clsid_key_utf16 = encode_wide_with_nul(&clsid_key);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, PCWSTR(clsid_key_utf16.as_ptr()));
    }
}

fn register_profiles(module_utf16: &[u16]) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let profiles: ITfInputProcessorProfiles =
        unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)? };
    let description_with_nul = encode_wide_with_nul(TEXTSERVICE_DESCRIPTION);
    let icon_with_nul: Vec<u16> = module_utf16.iter().copied().chain(std::iter::once(0)).collect();

    unsafe {
        let _ = profiles.Unregister(&CLSID_TEXTSERVICE);
        profiles.Register(&CLSID_TEXTSERVICE)?;
        profiles.AddLanguageProfile(
            &CLSID_TEXTSERVICE,
            TEXTSERVICE_LANGID,
            &GUID_PROFILE,
            &description_with_nul[..description_with_nul.len() - 1],
            &icon_with_nul[..icon_with_nul.len() - 1],
            0,
        )?;
    }
    Ok(())
}

fn unregister_profiles() {
    let Ok(profiles) = (unsafe {
        CoCreateInstance::<_, ITfInputProcessorProfiles>(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
    }) else {
        return;
    };
    unsafe {
        let _ = profiles.Unregister(&CLSID_TEXTSERVICE);
    }
}

const SUPPORT_CATEGORIES: [&windows::core::GUID; 4] = [
    &GUID_TFCAT_CATEGORY_OF_TIP,
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
];

fn register_categories() -> Result<()> {
    let categories: ITfCategoryMgr = unsafe { CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)? };
    for category in SUPPORT_CATEGORIES {
        unsafe {
            categories.RegisterCategory(&CLSID_TEXTSERVICE, category, &CLSID_TEXTSERVICE)?;
        }
    }
    Ok(())
}

fn unregister_categories() {
    let Ok(categories) =
        (unsafe { CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER) })
    else {
        return;
    };
    for category in SUPPORT_CATEGORIES {
        unsafe {
            let _ = categories.UnregisterCategory(&CLSID_TEXTSERVICE, category, &CLSID_TEXTSERVICE);
        }
    }
}

fn set_registry_string(hkey: HKEY, name: Option<PCWSTR>, value: &[u16]) -> Result<()> {
    let bytes: Vec<u8> = value.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    check_win32(unsafe { RegSetValueExW(hkey, name.unwrap_or(PCWSTR::null()), None, REG_SZ, Some(&bytes)) })
}

fn check_win32(result: WIN32_ERROR) -> Result<()> {
    if result.0 == 0 {
        return Ok(());
    }
    Err(windows::core::Error::new(
        E_FAIL,
        format!("Win32 registry error {}", result.0),
    ))
}

fn encode_wide_with_nul(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn guid_to_string(guid: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}
