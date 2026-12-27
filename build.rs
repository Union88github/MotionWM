use std::path::{Path, PathBuf};
use std::{env, fs};

const SOURCES: &str = "src/render/compositor";

/// The shaders of the compositor: source, entry point, shader model and the finished file.
const SHADERS: [(&str, &str, &str, &str); 5] = [
    ("validation/grid.hlsl", "CSMain", "cs_5_0", "grid.cso"),
    (
        "validation/page.hlsl",
        "FromTop",
        "cs_5_0",
        "page_from_top.cso",
    ),
    (
        "validation/page.hlsl",
        "FromBelow",
        "cs_5_0",
        "page_from_below.cso",
    ),
    ("capture/solid.hlsl", "VSMain", "vs_5_0", "solid_vs.cso"),
    ("capture/solid.hlsl", "PSMain", "ps_5_0", "solid_ps.cso"),
];

fn main() {
    println!("cargo:rerun-if-changed=desktop/motionwm.rc");
    println!("cargo:rerun-if-changed=assets/brand/icons/motionwm.ico");
    for (source, ..) in SHADERS {
        println!("cargo:rerun-if-changed={SOURCES}/{source}");
    }
    if env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        embed_icon_and_version(&out);
        for (source, entry, model, file) in SHADERS {
            let path = Path::new(SOURCES).join(source);
            let text = fs::read(&path).expect("read a shader");
            let code = shader::compile(&text, source, entry, model)
                .unwrap_or_else(|e| panic!("{} does not compile: {e}", path.display()));
            fs::write(out.join(file), code).expect("write a shader");
        }
    }
}

fn embed_icon_and_version(out: &Path) {
    let resource = out.join("motionwm.rc");
    let template = fs::read_to_string("desktop/motionwm.rc").expect("read the resource file");
    let part = |name: &str| env::var(format!("CARGO_PKG_VERSION_{name}")).expect("version");
    let (major, minor, patch) = (part("MAJOR"), part("MINOR"), part("PATCH"));
    let numbers = format!("{major},{minor},{patch},0");
    fs::write(
        &resource,
        template
            .replace("@NUMBERS@", &numbers)
            .replace("@VERSION@", &format!("{major}.{minor}.{patch}")),
    )
    .expect("write the resource file");
    embed_resource::compile_for(resource, ["motionwm"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed the MotionWM icon and version");
}

/// The shader compiler that comes with Windows.
#[cfg(windows)]
mod shader {
    use std::ffi::{CString, c_char, c_void};
    use std::ptr;

    const OPTIMIZATION_LEVEL3: u32 = 1 << 15;

    #[link(name = "d3dcompiler_47", kind = "raw-dylib")]
    unsafe extern "system" {
        fn D3DCompile(
            source: *const c_void,
            size: usize,
            name: *const c_char,
            defines: *const c_void,
            include: *const c_void,
            entry: *const c_char,
            model: *const c_char,
            flags: u32,
            effect_flags: u32,
            code: *mut *mut Blob,
            messages: *mut *mut Blob,
        ) -> i32;
    }

    /// An `ID3DBlob`.
    #[repr(C)]
    struct Blob {
        table: *const BlobTable,
    }

    #[repr(C)]
    struct BlobTable {
        query_interface: *const c_void,
        add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut Blob) -> u32,
        data: unsafe extern "system" fn(*mut Blob) -> *const u8,
        size: unsafe extern "system" fn(*mut Blob) -> usize,
    }

    /// The bytes of a blob, which is gone afterwards.
    fn take(blob: *mut Blob) -> Vec<u8> {
        if blob.is_null() {
            return Vec::new();
        }
        unsafe {
            let table = &*(*blob).table;
            let bytes = std::slice::from_raw_parts((table.data)(blob), (table.size)(blob)).to_vec();
            (table.release)(blob);
            bytes
        }
    }

    pub fn compile(source: &[u8], name: &str, entry: &str, model: &str) -> Result<Vec<u8>, String> {
        let text = |s: &str| CString::new(s).map_err(|e| e.to_string());
        let (name, entry, model) = (text(name)?, text(entry)?, text(model)?);
        let (mut code, mut messages) = (ptr::null_mut(), ptr::null_mut());
        let result = unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                name.as_ptr(),
                ptr::null(),
                ptr::null(),
                entry.as_ptr(),
                model.as_ptr(),
                OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                &mut messages,
            )
        };
        let (code, messages) = (take(code), take(messages));
        if result < 0 || code.is_empty() {
            return Err(String::from_utf8_lossy(&messages).into_owned());
        }
        Ok(code)
    }
}

#[cfg(not(windows))]
mod shader {
    pub fn compile(_: &[u8], _: &str, _: &str, _: &str) -> Result<Vec<u8>, String> {
        Err("the shader compiler only exists on Windows".to_owned())
    }
}
