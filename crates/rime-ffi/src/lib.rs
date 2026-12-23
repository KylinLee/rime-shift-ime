#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};
use std::mem::size_of;

pub type RimeSessionId = usize;
pub type Bool = c_int;

#[repr(C)]
pub struct RimeTraits {
    pub data_size: c_int,
    pub shared_data_dir: *const c_char,
    pub user_data_dir: *const c_char,
    pub distribution_name: *const c_char,
    pub distribution_code_name: *const c_char,
    pub distribution_version: *const c_char,
    pub app_name: *const c_char,
    pub modules: *const *const c_char,
    pub min_log_level: c_int,
    pub log_dir: *const c_char,
    pub prebuilt_data_dir: *const c_char,
    pub staging_dir: *const c_char,
}

#[repr(C)]
pub struct RimeCandidate {
    pub text: *mut c_char,
    pub comment: *mut c_char,
    pub reserved: *mut c_void,
}

#[repr(C)]
pub struct RimeMenu {
    pub page_size: c_int,
    pub page_no: c_int,
    pub is_last_page: Bool,
    pub highlighted_candidate_index: c_int,
    pub num_candidates: c_int,
    pub candidates: *mut RimeCandidate,
    pub select_keys: *mut c_char,
}

#[repr(C)]
pub struct RimeComposition {
    pub length: c_int,
    pub cursor_pos: c_int,
    pub sel_start: c_int,
    pub sel_end: c_int,
    pub preedit: *mut c_char,
}

#[repr(C)]
pub struct RimeContext {
    pub data_size: c_int,
    pub composition: RimeComposition,
    pub menu: RimeMenu,
    pub commit_text_preview: *mut c_char,
    pub select_labels: *mut *mut c_char,
}

#[repr(C)]
pub struct RimeCommit {
    pub data_size: c_int,
    pub text: *mut c_char,
}

#[repr(C)]
pub struct RimeStatus {
    pub data_size: c_int,
    pub schema_id: *mut c_char,
    pub schema_name: *mut c_char,
    pub is_disabled: Bool,
    pub is_composing: Bool,
    pub is_ascii_mode: Bool,
    pub is_full_shape: Bool,
    pub is_simplified: Bool,
    pub is_traditional: Bool,
    pub is_ascii_punct: Bool,
}

pub fn data_struct_size<T>() -> c_int {
    (size_of::<T>() - size_of::<c_int>()) as c_int
}

macro_rules! impl_zeroed_default {
    ($type:ty) => {
        impl Default for $type {
            fn default() -> Self {
                let mut value: Self = unsafe { std::mem::zeroed() };
                value.data_size = data_struct_size::<Self>();
                value
            }
        }
    };
}

impl_zeroed_default!(RimeTraits);
impl_zeroed_default!(RimeContext);
impl_zeroed_default!(RimeCommit);
impl_zeroed_default!(RimeStatus);

unsafe extern "C" {
    pub fn RimeInitialize(traits: *mut RimeTraits);
    pub fn RimeFinalize();
    pub fn RimeStartMaintenance(full_check: Bool) -> Bool;
    pub fn RimeJoinMaintenanceThread();
    pub fn RimeCreateSession() -> RimeSessionId;
    pub fn RimeDestroySession(session_id: RimeSessionId) -> Bool;
    pub fn RimeProcessKey(session_id: RimeSessionId, keycode: c_int, mask: c_int) -> Bool;
    pub fn RimeCommitComposition(session_id: RimeSessionId) -> Bool;
    pub fn RimeClearComposition(session_id: RimeSessionId);
    pub fn RimeGetContext(session_id: RimeSessionId, context: *mut RimeContext) -> Bool;
    pub fn RimeFreeContext(context: *mut RimeContext) -> Bool;
    pub fn RimeGetCommit(session_id: RimeSessionId, commit: *mut RimeCommit) -> Bool;
    pub fn RimeFreeCommit(commit: *mut RimeCommit) -> Bool;
    pub fn RimeGetStatus(session_id: RimeSessionId, status: *mut RimeStatus) -> Bool;
    pub fn RimeFreeStatus(status: *mut RimeStatus) -> Bool;
    pub fn RimeSelectCandidate(session_id: RimeSessionId, index: usize) -> Bool;
    pub fn RimeSelectCandidateOnCurrentPage(session_id: RimeSessionId, index: usize) -> Bool;
    pub fn RimeSetInput(session_id: RimeSessionId, input: *const c_char) -> Bool;
    pub fn RimeSetOption(session_id: RimeSessionId, option: *const c_char, value: Bool);
    pub fn RimeGetOption(session_id: RimeSessionId, option: *const c_char) -> Bool;
}
