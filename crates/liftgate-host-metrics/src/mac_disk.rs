//! APFS volumes on the same drive share counters. Query each storage driver once.
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty,
    IORegistryEntryGetRegistryEntryID, IOServiceGetMatchingServices, IOServiceMatching,
    io_object_t,
};

struct Object(io_object_t);

impl Drop for Object {
    fn drop(&mut self) {
        IOObjectRelease(self.0);
    }
}

pub(super) fn observe(disks: &mut super::Devices) {
    // SAFETY: the class name is a static NUL-terminated string.
    let Some(query) = (unsafe { IOServiceMatching(c"IOBlockStorageDriver".as_ptr()) }) else {
        return;
    };
    let matching = CFRetained::<CFDictionary>::from(&query);
    let mut iterator = 0;
    // SAFETY: IOKit consumes its own reference to the matching dictionary and
    // writes to the live out parameter. Port zero selects the default registry.
    let status = unsafe { IOServiceGetMatchingServices(0, Some(matching), &raw mut iterator) };
    if status != 0 || iterator == 0 {
        return;
    }
    let iterator = Object(iterator);
    loop {
        let object = IOIteratorNext(iterator.0);
        if object == 0 {
            break;
        }
        let driver = Object(object);
        let mut id = 0;
        // SAFETY: the live service and writable registry ID outlive this call.
        if unsafe { IORegistryEntryGetRegistryEntryID(driver.0, &raw mut id) } == 0
            && let Some((read, write)) = counters(driver)
        {
            disks.observe(&id.to_ne_bytes(), [read, write]);
        }
    }
}

fn counters(driver: Object) -> Option<(u64, u64)> {
    let key = CFString::from_static_str("Statistics");
    // SAFETY: the driver and property key outlive this call. The returned property
    // is retained and only accessed after checking its concrete type.
    let stats = unsafe { IORegistryEntryCreateCFProperty(driver.0, Some(&key), None, 0) }?;
    let dict = stats.downcast::<CFDictionary>().ok()?;
    // SAFETY: IOKit registry properties are CF property lists with string keys
    // and CFType values. Check the individual number types before conversion.
    let dict = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(dict) };
    let bytes = |name: &'static str| {
        let n = dict
            .get(&CFString::from_static_str(name))?
            .downcast::<CFNumber>()
            .ok()?;
        u64::try_from(n.as_i64()?).ok()
    };
    Some((bytes("Bytes (Read)")?, bytes("Bytes (Write)")?))
}
