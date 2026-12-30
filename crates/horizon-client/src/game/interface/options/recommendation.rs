//! A starting point for the preset picker. This doesn't run a benchmark, apply a preset
//! or alter the first-launch defaults. A probe may outlive the menu. It owns only an
//! adapter description and the place to put its readings.
use horizon_telemetry::system;
use std::{
    cell::RefCell,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use wgpu::{AdapterInfo, DeviceType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Fastest,
    Fast,
    Balanced,
    Quality,
}

#[derive(Clone, Copy, Debug, Default)]
struct Hardware {
    threads: Option<usize>,
    ram_mib: Option<u64>,
    vram_mib: Option<u32>,
    storage: Option<&'static str>,
}

impl Hardware {
    fn read(info: &AdapterInfo) -> Self {
        let vram_mib = if info.device_type == DeviceType::DiscreteGpu {
            system::adapter_vram_mb(
                system::gpu_vendor(&info.name, info.vendor),
                &info.name,
                &info.device_pci_bus_id,
            )
            .filter(|&mib| mib > 0)
        } else {
            None
        };
        Self {
            // Respect affinity and CPU quotas rather than counting the host's threads.
            threads: std::thread::available_parallelism().ok().map(usize::from),
            ram_mib: system::ram_bytes().map(|bytes| bytes >> 20),
            vram_mib,
            // The game folder is the working directory, including with --game-dir.
            storage: std::env::current_dir()
                .ok()
                .and_then(|dir| system::storage(&dir)),
        }
    }

    /// A short view for low-memory and shared graphics, then a moderate one with far
    /// terrain off. Only suggest drawing far terrain with positive evidence for every
    /// input. CPU threads and memory sizes estimate capacity, not a frame rate.
    fn suggest(self, gpu: DeviceType, tight: bool) -> (Choice, &'static str) {
        use Choice::*;
        if gpu == DeviceType::Cpu {
            return (Fastest, "horizon.graphics.suggest.software");
        }
        if self.ram_mib.is_some_and(|mb| mb <= 4096) {
            return (Fastest, "horizon.graphics.suggest.ram");
        }
        if self.threads.is_some_and(|n| n <= 2) {
            return (Fastest, "horizon.graphics.suggest.cpu");
        }
        if self.vram_mib.is_some_and(|mb| mb <= 1024) {
            return (Fastest, "horizon.graphics.suggest.vram");
        }
        if tight {
            return (Fast, "horizon.graphics.suggest.pressure");
        }
        if gpu == DeviceType::IntegratedGpu {
            return (Fast, "horizon.graphics.suggest.shared");
        }
        if self.ram_mib.is_some_and(|mb| mb <= 8192) {
            return (Fast, "horizon.graphics.suggest.ram");
        }
        if self.threads.is_some_and(|n| n <= 4) {
            return (Fast, "horizon.graphics.suggest.cpu");
        }
        if self.vram_mib.is_some_and(|mb| mb <= 2048) {
            return (Fast, "horizon.graphics.suggest.vram");
        }
        if gpu != DeviceType::DiscreteGpu {
            return (Fast, "horizon.graphics.suggest.unknown");
        }
        if self.storage == Some("hdd") {
            return (Balanced, "horizon.graphics.suggest.disk");
        }
        match (self.threads, self.ram_mib, self.vram_mib, self.storage) {
            (Some(8..), Some(16385..), Some(6144..), Some("ssd" | "nvme")) => {
                (Quality, "horizon.graphics.suggest.far")
            }
            (Some(_), Some(_), Some(_), Some(_)) => (Balanced, "horizon.graphics.suggest.mid"),
            _ => (Balanced, "horizon.graphics.suggest.unknown"),
        }
    }
}

struct Probe {
    adapter: AdapterInfo,
    started: Instant,
    hardware: OnceLock<Hardware>,
}

impl Probe {
    fn start(info: &AdapterInfo) -> Arc<Self> {
        let probe = Arc::new(Self {
            adapter: info.clone(),
            started: Instant::now(),
            hardware: OnceLock::new(),
        });
        let dest = probe.clone();
        if std::thread::Builder::new()
            .name("preset".into())
            .spawn(move || {
                let _ = dest.hardware.set(Hardware::read(&dest.adapter));
            })
            .is_err()
        {
            let _ = probe.hardware.set(Hardware::default());
        }
        probe
    }
}

pub(super) fn suggest(
    info: &AdapterInfo,
    memory_limit_mib: Option<u64>,
    tight: bool,
) -> Option<(Choice, &'static str)> {
    thread_local! {
        // One read across menu visits. A replacement renderer may use a different adapter.
        static PROBE: RefCell<Option<Arc<Probe>>> = const { RefCell::new(None) };
    }
    PROBE.with_borrow_mut(|current| {
        if current.as_ref().is_some_and(|probe| &probe.adapter != info) {
            *current = None;
        }
        let probe = current.get_or_insert_with(|| Probe::start(info));
        let mut hardware = match probe.hardware.get() {
            Some(hardware) => *hardware,
            // Some driver queries invoke another process. Leave the menu responsive
            // and give a conservative answer even if that process doesn't return.
            None if probe.started.elapsed() >= Duration::from_secs(5) => Hardware::default(),
            None => return None,
        };
        if let Some(limit) = memory_limit_mib {
            hardware.ram_mib = Some(hardware.ram_mib.unwrap_or(limit).min(limit));
        }
        Some(hardware.suggest(info.device_type, tight))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_view_requires_room_on_every_side() {
        use Choice::*;
        use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other};
        let desktop = Hardware {
            threads: Some(12),
            ram_mib: Some(32 << 10),
            vram_mib: Some(8 << 10),
            storage: Some("nvme"),
        };
        let shared = Hardware {
            threads: Some(4),
            ram_mib: Some(8 << 10),
            vram_mib: None,
            storage: Some("hdd"),
        };
        assert_eq!(shared.suggest(IntegratedGpu, false).0, Fast);
        assert_eq!(desktop.suggest(DiscreteGpu, false).0, Quality);
        assert_eq!(desktop.suggest(DiscreteGpu, true).0, Fast);
        assert_eq!(desktop.suggest(Cpu, false).0, Fastest);
        assert_eq!(desktop.suggest(Other, false).0, Fast);
        let ssd = Some("ssd");
        for (threads, ram_mib, vram_mib, storage, expected) in [
            (Some(2), Some(32768), Some(8192), ssd, Fastest),
            (Some(4), Some(32768), Some(8192), ssd, Fast),
            (Some(8), Some(4096), Some(8192), ssd, Fastest),
            (Some(8), Some(8192), Some(8192), ssd, Fast),
            (Some(8), Some(16384), Some(8192), ssd, Balanced),
            (Some(8), Some(32768), Some(1024), ssd, Fastest),
            (Some(8), Some(32768), Some(2048), ssd, Fast),
            (Some(8), Some(32768), Some(4096), ssd, Balanced),
            (Some(8), Some(32768), Some(6144), ssd, Quality),
            (Some(8), Some(32768), None, ssd, Balanced),
            (Some(8), None, Some(8192), ssd, Balanced),
            (None, Some(32768), Some(8192), ssd, Balanced),
            (Some(8), Some(32768), Some(8192), Some("hdd"), Balanced),
            (Some(8), Some(32768), Some(8192), None, Balanced),
        ] {
            let machine = Hardware {
                threads,
                ram_mib,
                vram_mib,
                storage,
            };
            assert_eq!(
                machine.suggest(DiscreteGpu, false).0,
                expected,
                "{machine:?}"
            );
        }
    }
}
