mod b1_format;

use b1_format::{
    add_files_to_archive, delete_entries_from_archive, extract_entries, open_and_index,
    B1ArchiveIndex, B1Entry,
};
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jstring};
use jni::JNIEnv;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

struct AppSession {
    archive: Option<B1ArchiveIndex>,
    /// Persistent search query & results:
    /// Only cleared when user explicitly clears search OR opens another .b1 archive.
    search_query: Option<String>,
    search_results: Vec<B1Entry>,
}

impl AppSession {
    fn new() -> Self {
        Self {
            archive: None,
            search_query: None,
            search_results: Vec::new(),
        }
    }
}

static SESSION: OnceLock<Mutex<AppSession>> = OnceLock::new();

fn session() -> &'static Mutex<AppSession> {
    SESSION.get_or_init(|| Mutex::new(AppSession::new()))
}

#[derive(Serialize)]
struct ApiResponse<T: Serialize> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
}

#[derive(Serialize)]
struct ArchiveSummary {
    archive_path: String,
    file_size: u64,
    total_entries: usize,
    entries: Vec<B1Entry>,
}

#[derive(Serialize)]
struct SearchStateDto {
    active: bool,
    query: String,
    results: Vec<B1Entry>,
}

fn to_jstring(env: &mut JNIEnv, json: String) -> jstring {
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn ok_json<T: Serialize>(env: &mut JNIEnv, data: T) -> jstring {
    let resp = ApiResponse {
        ok: true,
        error: None,
        data: Some(data),
    };
    let s = serde_json::to_string(&resp).unwrap_or_else(|_| r#"{"ok":false,"error":"serialize"}"#.into());
    to_jstring(env, s)
}

fn err_json(env: &mut JNIEnv, msg: &str) -> jstring {
    let resp: ApiResponse<()> = ApiResponse {
        ok: false,
        error: Some(msg.to_string()),
        data: None,
    };
    let s = serde_json::to_string(&resp).unwrap_or_else(|_| r#"{"ok":false,"error":"error"}"#.into());
    to_jstring(env, s)
}

fn get_rust_str(env: &mut JNIEnv, s: &JString) -> Result<String, String> {
    env.get_string(s)
        .map(|js| js.into())
        .map_err(|e| format!("JNI string error: {e}"))
}

/// Open & index a .b1 archive. Automatically resets any previous search list.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeOpenArchive<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jstring {
    let path_str = match get_rust_str(&mut env, &path) {
        Ok(s) => s,
        Err(e) => return err_json(&mut env, &e),
    };

    match open_and_index(Path::new(&path_str)) {
        Ok(idx) => {
            let summary = ArchiveSummary {
                archive_path: idx.archive_path.to_string_lossy().into_owned(),
                file_size: idx.file_size,
                total_entries: idx.entries.len(),
                entries: idx.entries.clone(),
            };
            let mut guard = session().lock().unwrap();
            guard.archive = Some(idx);
            // Opening a different .b1 archive clears previous search results
            guard.search_query = None;
            guard.search_results.clear();
            ok_json(&mut env, summary)
        }
        Err(e) => err_json(&mut env, &format!("Cannot open .b1: {e}")),
    }
}

/// Return current archive entries (or active search results if search is locked).
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeGetSearchState<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let guard = session().lock().unwrap();
    let dto = SearchStateDto {
        active: guard.search_query.is_some(),
        query: guard.search_query.clone().unwrap_or_default(),
        results: guard.search_results.clone(),
    };
    ok_json(&mut env, dto)
}

/// Fast case-insensitive filename search inside the loaded .b1 archive.
/// Results persist in Rust session until nativeClearSearch or nativeOpenArchive is called.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeSearch<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    query: JString<'local>,
) -> jstring {
    let q = match get_rust_str(&mut env, &query) {
        Ok(s) => s.trim().to_string(),
        Err(e) => return err_json(&mut env, &e),
    };

    let mut guard = session().lock().unwrap();
    let archive = match &guard.archive {
        Some(a) => a,
        None => return err_json(&mut env, "No .b1 archive loaded"),
    };

    if q.is_empty() {
        // Keep existing results if query is empty; clearing requires explicit Clear button
        let dto = SearchStateDto {
            active: guard.search_query.is_some(),
            query: guard.search_query.clone().unwrap_or_default(),
            results: guard.search_results.clone(),
        };
        return ok_json(&mut env, dto);
    }

    let q_lower = q.to_lowercase();
    let matches: Vec<B1Entry> = archive
        .entries
        .iter()
        .filter(|e| e.path.to_lowercase().contains(&q_lower))
        .cloned()
        .collect();

    guard.search_query = Some(q.clone());
    guard.search_results = matches.clone();

    let dto = SearchStateDto {
        active: true,
        query: q,
        results: matches,
    };
    ok_json(&mut env, dto)
}

/// Explicitly clear the persistent search list and return all entries.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeClearSearch<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let mut guard = session().lock().unwrap();
    guard.search_query = None;
    guard.search_results.clear();

    let entries = guard
        .archive
        .as_ref()
        .map(|a| a.entries.clone())
        .unwrap_or_default();
    ok_json(&mut env, entries)
}

/// Extract selected entry IDs (JSON array of u64, or "[]" for all) to `dest_dir`.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeExtract<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    dest_dir: JString<'local>,
    ids_json: JString<'local>,
) -> jstring {
    let dest_str = match get_rust_str(&mut env, &dest_dir) {
        Ok(s) => s,
        Err(e) => return err_json(&mut env, &e),
    };
    let ids_str = match get_rust_str(&mut env, &ids_json) {
        Ok(s) => s,
        Err(e) => return err_json(&mut env, &e),
    };

    let ids: Vec<u64> = serde_json::from_str(&ids_str).unwrap_or_default();

    let guard = session().lock().unwrap();
    let archive = match &guard.archive {
        Some(a) => a,
        None => return err_json(&mut env, "No .b1 archive loaded"),
    };

    match extract_entries(archive, Path::new(&dest_str), &ids) {
        Ok(count) => ok_json(&mut env, count),
        Err(e) => err_json(&mut env, &format!("Extract failed: {e}")),
    }
}

/// Add external files (JSON array of absolute paths) into the currently open .b1 archive.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeAddFiles<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    paths_json: JString<'local>,
    use_lzma: jboolean,
) -> jstring {
    let paths_str = match get_rust_str(&mut env, &paths_json) {
        Ok(s) => s,
        Err(e) => return err_json(&mut env, &e),
    };
    let paths: Vec<PathBuf> = match serde_json::from_str::<Vec<String>>(&paths_str) {
        Ok(v) => v.into_iter().map(PathBuf::from).collect(),
        Err(e) => return err_json(&mut env, &format!("Invalid file paths JSON: {e}")),
    };

    let mut guard = session().lock().unwrap();
    let archive = match &guard.archive {
        Some(a) => a,
        None => return err_json(&mut env, "No .b1 archive loaded"),
    };

    match add_files_to_archive(archive, &paths, use_lzma != 0) {
        Ok(new_idx) => {
            // Re-run active search if one was locked
            if let Some(ref q) = guard.search_query {
                let q_lower = q.to_lowercase();
                guard.search_results = new_idx
                    .entries
                    .iter()
                    .filter(|e| e.path.to_lowercase().contains(&q_lower))
                    .cloned()
                    .collect();
            }
            let summary = ArchiveSummary {
                archive_path: new_idx.archive_path.to_string_lossy().into_owned(),
                file_size: new_idx.file_size,
                total_entries: new_idx.entries.len(),
                entries: new_idx.entries.clone(),
            };
            guard.archive = Some(new_idx);
            ok_json(&mut env, summary)
        }
        Err(e) => err_json(&mut env, &format!("Add files failed: {e}")),
    }
}

/// Delete entries by IDs (JSON array of u64) from the currently open .b1 archive.
#[no_mangle]
pub extern "system" fn Java_com_b1viewer_app_B1Core_nativeDeleteEntries<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    ids_json: JString<'local>,
) -> jstring {
    let ids_str = match get_rust_str(&mut env, &ids_json) {
        Ok(s) => s,
        Err(e) => return err_json(&mut env, &e),
    };
    let ids: Vec<u64> = match serde_json::from_str(&ids_str) {
        Ok(v) => v,
        Err(e) => return err_json(&mut env, &format!("Invalid IDs JSON: {e}")),
    };

    let mut guard = session().lock().unwrap();
    let archive = match &guard.archive {
        Some(a) => a,
        None => return err_json(&mut env, "No .b1 archive loaded"),
    };

    match delete_entries_from_archive(archive, &ids) {
        Ok(new_idx) => {
            if let Some(ref q) = guard.search_query {
                let q_lower = q.to_lowercase();
                guard.search_results = new_idx
                    .entries
                    .iter()
                    .filter(|e| e.path.to_lowercase().contains(&q_lower))
                    .cloned()
                    .collect();
            }
            let summary = ArchiveSummary {
                archive_path: new_idx.archive_path.to_string_lossy().into_owned(),
                file_size: new_idx.file_size,
                total_entries: new_idx.entries.len(),
                entries: new_idx.entries.clone(),
            };
            guard.archive = Some(new_idx);
            ok_json(&mut env, summary)
        }
        Err(e) => err_json(&mut env, &format!("Delete failed: {e}")),
    }
}
