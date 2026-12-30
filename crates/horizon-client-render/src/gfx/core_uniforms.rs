//! The four std140 blocks in `core_shader::BLOCKS` order, at dynamic uniform alignment.
use glam::Mat4;

pub(super) const BLOCK_OFFSETS: [u64; 4] = [0, 256, 512, 768];
pub(super) const BLOCK_SIZES: [u64; 4] = [48, 64, 160, 48];
pub(super) const UNIFORM_SIZE: u64 = 1024;
pub(super) type Uniforms = [u8; UNIFORM_SIZE as usize];

pub(super) fn uniforms(
    globals: [u8; 48],
    projection: Mat4,
    model_view: Mat4,
    color: [f32; 4],
    fog_color: [f32; 4],
    fog: [f32; 6],
) -> Uniforms {
    let mut bytes = [0; UNIFORM_SIZE as usize];
    bytes[..48].copy_from_slice(&globals);
    bytes[256..320].copy_from_slice(bytemuck::bytes_of(&projection.to_cols_array()));
    bytes[512..576].copy_from_slice(bytemuck::bytes_of(&model_view.to_cols_array()));
    bytes[576..640].copy_from_slice(bytemuck::bytes_of(&Mat4::IDENTITY.to_cols_array()));
    bytes[640..656].copy_from_slice(bytemuck::bytes_of(&color));
    bytes[768..784].copy_from_slice(bytemuck::bytes_of(&fog_color));
    bytes[784..808].copy_from_slice(bytemuck::bytes_of(&fog));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn std140_blocks_preserve_raw_globals_and_zero_all_padding() {
        let globals = std::array::from_fn(|i| 255 - i as u8);
        let projection = std::array::from_fn(|i| (i + 1) as f32);
        let model = std::array::from_fn(|i| (i + 17) as f32);
        let bytes = uniforms(
            globals,
            Mat4::from_cols_array(&projection),
            Mat4::from_cols_array(&model),
            [33., 34., 35., 36.],
            [37., 38., 39., 40.],
            [41., 42., 43., 44., 45., 46.],
        );
        let mut expected = [0u8; 1024];
        expected[..48].copy_from_slice(&globals);
        for (i, word) in expected
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
            .skip(12)
        {
            let value = match i {
                64..80 => (i - 63) as f32,
                128..144 => (i - 111) as f32,
                144 | 149 | 154 | 159 => 1.,
                160..164 => (i - 127) as f32,
                192..202 => (i - 155) as f32,
                _ => 0.,
            };
            *word = value.to_ne_bytes();
        }
        assert_eq!(bytes, expected);
    }
}
