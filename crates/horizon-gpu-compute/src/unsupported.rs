//! Where there is no Vulkan: every program is refused, and the CPU does the work.
use crate::{Error, Program, Step};
use std::{convert::Infallible, path::Path, sync::Arc, sync::atomic::AtomicU32};

pub struct Gpu(Infallible);
impl Gpu {
    pub fn get(_cache: &Path) -> Result<Arc<Self>, Error> {
        Err("this system has no Vulkan".into())
    }
    pub fn name(&self) -> &str {
        match self.0 {}
    }
}
pub struct Frame(Infallible);
impl Frame {
    pub fn words(&self, _name: &str) -> &[AtomicU32] {
        match self.0 {}
    }
}
pub struct Kit(Infallible);
impl Kit {
    pub fn open(_gpu: &Arc<Gpu>, _program: Program) -> Result<Self, Error> {
        Err("this system has no Vulkan".into())
    }
    pub fn proof(&self) -> &crate::ProgramProof {
        match self.0 {}
    }
    pub fn gpu(&self) -> &Arc<Gpu> {
        match self.0 {}
    }
    pub fn twin(&self) -> Result<Self, Error> {
        match self.0 {}
    }
    pub fn wake(&mut self) -> Result<Vec<Arc<Frame>>, Error> {
        match self.0 {}
    }
    pub fn times(&self) -> Vec<f64> {
        match self.0 {}
    }
    pub fn sleep(&mut self) {
        match self.0 {}
    }
    pub fn proven(&self) -> bool {
        match self.0 {}
    }
    pub fn prove(&mut self) {
        match self.0 {}
    }
    pub fn refuse(&mut self) {
        match self.0 {}
    }
    pub fn run(&mut self, _frame: &Frame, _used: &[(&str, u64)]) -> Result<Vec<u64>, Error> {
        match self.0 {}
    }
    pub fn run_steps(
        &mut self,
        _steps: &mut Vec<Step>,
        _frame: &Frame,
        _used: &[(&str, u64)],
    ) -> Result<Vec<u64>, Error> {
        match self.0 {}
    }
}
