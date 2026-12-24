//! Loading a VST3 module and reading what its factory lists.
//!
//! A `.vst3` is a bundle directory on Windows (`Contents/x86_64-win/<name>`)
//! or a single module file. The factory stays loaded for the life of the
//! process, like a CLAP entry: many plugins do not survive being unloaded and
//! loaded again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use confluence_api::PluginInfo;
use vst3::Steinberg::{
    kResultOk, IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactory3, IPluginFactory3Trait,
    IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo, TUID,
};
use vst3::{ComPtr, Interface};

use super::host::{c_string, wide_string};
use super::uid;
use crate::Described;

/// The factory category of an audio effect or instrument.
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

type GetPluginFactory = unsafe extern "system" fn() -> *mut IPluginFactory;
type ModuleEntry = unsafe extern "system" fn() -> bool;

thread_local! {
    /// Every VST3 bundle loaded, kept until the process ends.
    static MODULES: RefCell<HashMap<PathBuf, Rc<Module>>> = RefCell::new(HashMap::new());
}

/// A loaded VST3 module. Plugins created from it keep it loaded.
pub(crate) struct Module {
    /// The bundle (or module file) the caller named.
    bundle: PathBuf,
    factory: Option<ComPtr<IPluginFactory>>,
    library: libloading::Library,
    entered: bool,
}

impl std::fmt::Debug for Module {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Module").field("bundle", &self.bundle).finish_non_exhaustive()
    }
}

/// The bundle at `path`, or the copy already loaded. Runs the module's code:
/// only call it where a crashing plugin is acceptable (the scan process) or
/// after the load check.
pub(crate) fn module_for(path: &Path) -> Result<Rc<Module>, String> {
    if let Some(module) = MODULES.with(|m| m.borrow().get(path).cloned()) {
        return Ok(module);
    }
    // SAFETY: the caller accepts running the module's code.
    let module = Rc::new(unsafe { Module::open(path) }?);
    MODULES.with(|m| m.borrow_mut().insert(path.to_path_buf(), module.clone()));
    Ok(module)
}

/// The classes in the bundle at `path`, as the scanner lists them.
pub(crate) fn describe(path: &Path) -> Result<Vec<Described>, String> {
    let module = module_for(path)?;
    let classes = module.described();
    if classes.is_empty() {
        return Err(format!("{} has no VST3 audio plugins", path.display()));
    }
    Ok(classes)
}

/// The module file inside a `.vst3` bundle.
#[cfg(all(windows, target_arch = "x86_64"))]
const ARCHITECTURE_FOLDER: &str = "x86_64-win";
#[cfg(all(windows, target_arch = "x86"))]
const ARCHITECTURE_FOLDER: &str = "x86-win";
#[cfg(all(windows, target_arch = "aarch64"))]
const ARCHITECTURE_FOLDER: &str = "arm64-win";

#[cfg(windows)]
fn binary_path(bundle: &Path) -> PathBuf {
    if !bundle.is_dir() {
        return bundle.to_path_buf();
    }
    let name = bundle.file_name().unwrap_or_default();
    bundle.join("Contents").join(ARCHITECTURE_FOLDER).join(name)
}

/// Elsewhere a VST3 module is opened as given (macOS bundles also need their
/// bundle entry point, which this host does not call).
#[cfg(not(windows))]
fn binary_path(bundle: &Path) -> PathBuf {
    bundle.to_path_buf()
}

impl Module {
    /// # Safety
    ///
    /// Loads and runs the module's code in this process.
    unsafe fn open(path: &Path) -> Result<Module, String> {
        let binary = binary_path(path);
        // SAFETY: loading the module is what the caller asked for.
        let library = unsafe { libloading::Library::new(&binary) }
            .map_err(|e| format!("{} could not be loaded: {e}", path.display()))?;
        // From here on a failure drops `module`, which runs ExitDll when it
        // was entered.
        let mut module = Module { bundle: path.to_path_buf(), factory: None, library, entered: false };
        // SAFETY: InitDll and GetPluginFactory have these signatures in the
        // VST3 module ABI; the library stays loaded in `module`.
        unsafe {
            if let Ok(init) = module.library.get::<ModuleEntry>(b"InitDll\0") {
                if !init() {
                    return Err(format!("{} refused to start", path.display()));
                }
                module.entered = true;
            }
            let get_factory = module
                .library
                .get::<GetPluginFactory>(b"GetPluginFactory\0")
                .map_err(|e| format!("{} is not a VST3 plugin: {e}", path.display()))?;
            let factory = get_factory();
            module.factory =
                Some(ComPtr::from_raw(factory).ok_or_else(|| format!("{} has no plugin factory", path.display()))?);
        }
        Ok(module)
    }

    fn factory(&self) -> Result<&ComPtr<IPluginFactory>, String> {
        self.factory.as_ref().ok_or_else(|| format!("{} was unloaded", self.bundle.display()))
    }

    /// The audio module classes (effects and instruments) in this module,
    /// and their sub categories (`Fx`, `Reverb`).
    fn described(&self) -> Vec<Described> {
        self.all_audio_classes().into_iter().map(|(_, d)| d).collect()
    }

    /// The class `id` (canonical 32-digit hex) and its description.
    pub(crate) fn find_class(&self, id: &str) -> Result<(TUID, PluginInfo), String> {
        let wanted = uid::from_string(id).ok_or_else(|| format!("{id} is not a VST3 class id"))?;
        self.audio_classes()
            .into_iter()
            .find(|(cid, _)| *cid == wanted)
            .ok_or_else(|| format!("{} has no plugin {id}", self.bundle.display()))
    }

    fn audio_classes(&self) -> Vec<(TUID, PluginInfo)> {
        self.all_audio_classes().into_iter().map(|(cid, d)| (cid, d.info)).collect()
    }

    fn all_audio_classes(&self) -> Vec<(TUID, Described)> {
        let Ok(factory) = self.factory() else { return Vec::new() };
        let mut factory_info: PFactoryInfo = unsafe { std::mem::zeroed() };
        // SAFETY: the factory is alive, and the out-parameter is a local.
        unsafe { factory.getFactoryInfo(&mut factory_info) };
        let factory_vendor = c_string(&factory_info.vendor);
        // SAFETY: the factory is alive; countClasses takes no arguments.
        let count = unsafe { factory.countClasses() };
        let mut classes = Vec::new();
        for index in 0..count {
            let Some(class) = self.class_info(index) else { continue };
            if class.category != AUDIO_MODULE_CLASS {
                continue;
            }
            let name = class.name;
            let vendor = if class.vendor.is_empty() { factory_vendor.clone() } else { class.vendor };
            classes.push((
                class.cid,
                Described {
                    info: PluginInfo {
                        path: self.bundle.display().to_string(),
                        id: uid::to_string(&class.cid),
                        name,
                        vendor,
                        version: class.version,
                    },
                    kinds: class.kinds.split('|').map(str::trim).filter(|k| !k.is_empty()).map(Into::into).collect(),
                },
            ));
        }
        classes
    }

    /// The richest class description the factory offers (Unicode is only
    /// available through `IPluginFactory3`).
    fn class_info(&self, index: i32) -> Option<ClassInfo> {
        let factory = self.factory().ok()?;
        if let Some(factory3) = factory.cast::<IPluginFactory3>() {
            let mut info: PClassInfoW = unsafe { std::mem::zeroed() };
            // SAFETY: the factory is alive, and the out-parameter is a local.
            if unsafe { factory3.getClassInfoUnicode(index, &mut info) } == kResultOk {
                return Some(ClassInfo {
                    cid: info.cid,
                    category: c_string(&info.category),
                    name: wide_string(&info.name),
                    vendor: wide_string(&info.vendor),
                    version: wide_string(&info.version),
                    kinds: c_string(&info.subCategories),
                });
            }
        }
        if let Some(factory2) = factory.cast::<IPluginFactory2>() {
            let mut info: PClassInfo2 = unsafe { std::mem::zeroed() };
            // SAFETY: the factory is alive, and the out-parameter is a local.
            if unsafe { factory2.getClassInfo2(index, &mut info) } == kResultOk {
                return Some(ClassInfo {
                    cid: info.cid,
                    category: c_string(&info.category),
                    name: c_string(&info.name),
                    vendor: c_string(&info.vendor),
                    version: c_string(&info.version),
                    kinds: c_string(&info.subCategories),
                });
            }
        }
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        // SAFETY: the factory is alive, and the out-parameter is a local.
        (unsafe { factory.getClassInfo(index, &mut info) } == kResultOk).then(|| ClassInfo {
            cid: info.cid,
            category: c_string(&info.category),
            name: c_string(&info.name),
            vendor: String::new(),
            version: String::new(),
            kinds: String::new(),
        })
    }
}

/// One factory class, whichever `PClassInfo` version described it.
struct ClassInfo {
    cid: TUID,
    category: String,
    name: String,
    vendor: String,
    version: String,
    /// `Fx|Reverb`; empty when the factory does not say.
    kinds: String,
}

impl Drop for Module {
    fn drop(&mut self) {
        // The factory goes before the module's exit function, never after.
        drop(self.factory.take());
        if self.entered {
            // SAFETY: ExitDll has this signature in the VST3 module ABI, and
            // the library is still loaded here.
            unsafe {
                if let Ok(exit) = self.library.get::<ModuleEntry>(b"ExitDll\0") {
                    exit();
                }
            }
        }
    }
}

/// `cid` as the pointer a factory call takes. The factory reads 16 bytes.
pub(crate) fn cid_ptr(cid: &TUID) -> *const c_char {
    cid.as_ptr()
}

/// An interface's IID as a factory call takes it.
pub(crate) fn iid_ptr<I: Interface>() -> *const c_char {
    I::IID.as_ptr() as *const c_char
}

/// Creates `I` from the factory of `module` for class `cid`.
pub(crate) fn create<I: Interface>(module: &Module, cid: &TUID) -> Option<ComPtr<I>> {
    let factory = module.factory().ok()?;
    let mut object: *mut c_void = std::ptr::null_mut();
    // SAFETY: the factory is alive, both ids are 16-byte TUIDs, and `object`
    // is a local.
    let result = unsafe { factory.createInstance(cid_ptr(cid), iid_ptr::<I>(), &mut object) };
    if result != kResultOk {
        return None;
    }
    // SAFETY: createInstance returned an owned reference to the interface.
    unsafe { ComPtr::from_raw(object as *mut I) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("confluence-vst3-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    #[cfg(windows)]
    fn a_bundle_points_at_the_binary_inside_it() {
        let root = temp("bundle");
        let bundle = root.join("Demo.vst3");
        std::fs::create_dir_all(&bundle).unwrap();
        assert_eq!(binary_path(&bundle), bundle.join("Contents").join(ARCHITECTURE_FOLDER).join("Demo.vst3"));
        // A single-file module is its own binary.
        let single = root.join("Single.vst3");
        std::fs::write(&single, b"x").unwrap();
        assert_eq!(binary_path(&single), single);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn a_bundle_without_its_binary_is_refused_cleanly() {
        let root = temp("empty");
        let bundle = root.join("Empty.vst3");
        std::fs::create_dir_all(bundle.join("Contents").join(ARCHITECTURE_FOLDER)).unwrap();
        let error = describe(&bundle).unwrap_err();
        assert!(error.contains("could not be loaded"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
