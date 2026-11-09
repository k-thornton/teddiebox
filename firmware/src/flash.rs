//! The one `FlashStorage` handle, lent out to whoever needs raw flash access.
//!
//! Shared by OTA, `identity::load` and `wifikey`.

use core::sync::atomic::{AtomicU8, Ordering};
use esp_bootloader_esp_idf::partitions::FlashStorage;

/// The one flash handle, built on first use and kept for the life of the box.
///
/// `FlashStorage::new` is documented to panic if called twice. On this chip,
/// in practice, the second handle fails every read with `StorageError`, and
/// flash access stays broken until a reboot. So it is created only once.
static mut FLASH: Option<FlashStorage<'static>> = None;

/// Which core holds the one handle: [`FREE`], or 1 + the core's number.
///
/// This makes [`flash`] safe. No caller holds the handle across an `.await`
/// (every function that borrows it is synchronous), so a borrow always ends
/// soon. Callers run on both cores (the network task, which stores the Wi-Fi
/// key and writes OTA images, is on the second), so a borrow from the other
/// core waits for it. A second borrow from the same core could never be
/// returned, so it panics instead of creating two `&mut` to the peripheral.
static LENT: AtomicU8 = AtomicU8::new(FREE);
const FREE: u8 = 0;

/// The one flash handle, borrowed. Returns itself on drop.
pub(crate) struct Flash(&'static mut FlashStorage<'static>);

impl Drop for Flash {
    fn drop(&mut self) {
        LENT.store(FREE, Ordering::Release);
    }
}

impl core::ops::Deref for Flash {
    type Target = FlashStorage<'static>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl core::ops::DerefMut for Flash {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

/// Hands out the one flash handle.
///
/// Callers: the main loop's check ([`crate::ota::mark_valid`]), the console's
/// OTA commands ([`crate::ota::status`], [`crate::ota::write_probe`],
/// [`crate::ota::arm_boot`]), [`crate::identity::load`] and
/// [`crate::wifikey::load`] at boot, and [`crate::wifikey`]'s store from the
/// network task (on the second core). All are synchronous, so each is done
/// with the handle soon; the other core waits for it.
pub(crate) fn flash() -> Flash {
    let me = 1 + esp_hal::system::Cpu::current() as u8;
    loop {
        match LENT.compare_exchange(FREE, me, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => break,
            Err(holder) if holder == me => panic!("the flash handle is already lent out"),
            Err(_) => core::hint::spin_loop(),
        }
    }
    // SAFETY: `LENT` was free and this core has just claimed it, so no other
    // `&mut` to `FLASH` exists. It goes back to false only when the `Flash`
    // holding that reference is dropped.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(FLASH);
        // With both cores running, esp-storage refuses every write unless told
        // what to do with the other core: it may be executing from flash,
        // which a write makes unreadable. Auto-park stalls it for the length
        // of each write or erase.
        Flash(slot.get_or_insert_with(|| {
            FlashStorage::new(esp_hal::peripherals::FLASH::steal()).multicore_auto_park()
        }))
    }
}
