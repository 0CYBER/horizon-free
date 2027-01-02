//! What a [`Kit`](crate::Kit) runs.

/// A buffer's place and contents.
#[derive(Clone)]
pub enum Memory {
    /// The GPU's own, of this many bytes.
    Gpu(u64),
    /// The GPU's, with these contents from the start on.
    Table(Vec<u8>),
    /// Given anew for each run: this many bytes at most.
    Input(u64),
    /// Read back after a run.
    Output(u64),
}
#[derive(Clone, Copy, Debug)]
pub enum Groups {
    Direct([u32; 3]),
    /// The three words from word `1` of this buffer.
    Indirect(&'static str, u32),
}
#[derive(Clone)]
pub enum Step {
    Fill(&'static str, u32),
    Run {
        shader: &'static str,
        /// At most 32 words.
        push: Vec<u32>,
        groups: Groups,
    },
    Copy(&'static str, &'static str),
    /// Notes the GPU's clock: [`Kit::times`](crate::Kit::times) has the time between two of these.
    Time,
    /// After everything else, a copy of `unit` bytes for each that word `word` of the output `counts` counts.
    CopyCounted {
        from: &'static str,
        to: &'static str,
        counts: &'static str,
        word: usize,
        unit: u64,
    },
}
/// Shaders over buffers. Every shader sees the buffers of `bind`, in this order.
#[derive(Clone)]
pub struct Program {
    pub shaders: Vec<(&'static str, Vec<u32>)>,
    pub buffers: Vec<(&'static str, Memory)>,
    pub bind: Vec<&'static str>,
    pub steps: Vec<Step>,
    /// The tables with numbers of the world's seed. The others are the game's data, like the shaders.
    pub seeded: Vec<&'static str>,
    /// Whatever else of the game's data the results follow from, such as the numbers a `seeded` table or an
    /// input mixes with the seed's.
    pub data: Vec<u8>,
    /// How many sets of inputs and outputs there are: several let one be filled and another be read while
    /// the GPU works on a third.
    pub frames: usize,
}
impl Program {
    /// A number that changes with the shaders and the data they work with, but not with the seed: a data
    /// pack that only changes a number has to prove itself like one that changes a shader, a new world
    /// doesn't.
    pub fn fingerprint(&self) -> u64 {
        // FNV-1a.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |byte: u8| {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        };
        let length = |bytes: &[u8]| (bytes.len() as u64).to_le_bytes();
        for (name, words) in &self.shaders {
            name.bytes().for_each(&mut add);
            words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .for_each(&mut add);
        }
        for (name, memory) in &self.buffers {
            if let Memory::Table(bytes) = memory
                && !self.seeded.contains(name)
            {
                name.bytes().for_each(&mut add);
                length(bytes).into_iter().for_each(&mut add);
                bytes.iter().copied().for_each(&mut add);
            }
        }
        // The order is which buffer each shader finds at which place.
        for name in &self.bind {
            length(name.as_bytes()).into_iter().for_each(&mut add);
            name.bytes().for_each(&mut add);
        }
        self.data.iter().copied().for_each(&mut add);
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_of_the_game_s_data_changes_the_fingerprint_and_one_of_the_seed_does_not() {
        let program = |data: u8, table: u8, seeded: u8| Program {
            shaders: vec![("a", vec![1, 2, 3])],
            buffers: vec![
                ("table", Memory::Table(vec![table; 4])),
                ("seeds", Memory::Table(vec![seeded; 4])),
                ("room", Memory::Gpu(u64::from(seeded))),
            ],
            bind: Vec::new(),
            steps: Vec::new(),
            seeded: vec!["seeds"],
            data: vec![data],
            frames: 1,
        };
        let first = program(1, 1, 1).fingerprint();
        assert_eq!(first, program(1, 1, 2).fingerprint());
        assert_ne!(first, program(1, 2, 1).fingerprint());
        assert_ne!(first, program(2, 1, 1).fingerprint());
        let bound = |bind| {
            let program = Program {
                bind,
                ..program(1, 1, 1)
            };
            program.fingerprint()
        };
        assert_ne!(bound(vec!["table", "room"]), bound(vec!["room", "table"]));
    }
}
