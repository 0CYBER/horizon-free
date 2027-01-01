//! Hanging and block-attached entities: `Painting`, `Cushion`, `ItemFrame`, and `dye_index`.
use super::*;

impl Painting {
    /// Vanilla `[width, height, eye_height]` (`EntityType.PAINTING`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.5_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    pub fn step(&self) -> [i32; 3] {
        [[0, 0, 1], [-1, 0, 0], [0, 0, -1], [1, 0, 0]][usize::from(self.facing & 3)]
    }
    /// Direction.getCounterClockWise (the painting's left as it faces out).
    pub fn left(&self) -> [i32; 3] {
        [[1, 0, 0], [0, 0, 1], [-1, 0, 0], [0, 0, -1]][usize::from(self.facing & 3)]
    }
    /// Painting.calculateBoundingBox: (min, max), or the `entity_size` answer's
    /// box centered on the painting when a listener changed its size.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let s = self.step().map(f64::from);
        let l = self.left().map(f64::from);
        let off = |n: i32| if n % 2 == 0 { 0.5 } else { 0.0 };
        let (h, v) = (off(self.width), off(self.height));
        let c = [
            f64::from(self.pos[0]) + 0.5 - s[0] * 0.46875 + l[0] * h,
            f64::from(self.pos[1]) + 0.5 + v,
            f64::from(self.pos[2]) + 0.5 - s[2] * 0.46875 + l[2] * h,
        ];
        let [w, height, _] = self.dims();
        let vanilla = self.vanilla_dims();
        if w != vanilla[0] || height != vanilla[1] {
            let size = [f64::from(w), f64::from(height), f64::from(w)];
            return (
                std::array::from_fn(|i| c[i] - size[i] / 2.0),
                std::array::from_fn(|i| c[i] + size[i] / 2.0),
            );
        }
        let along_x = s[0] != 0.0;
        let size = [
            if along_x {
                0.0625
            } else {
                f64::from(self.width)
            },
            f64::from(self.height),
            if along_x {
                f64::from(self.width)
            } else {
                0.0625
            },
        ];
        (
            std::array::from_fn(|i| c[i] - size[i] / 2.0),
            std::array::from_fn(|i| c[i] + size[i] / 2.0),
        )
    }
}
/// The `DyeColor` ordinal of a colour name (`DyeColor.byName`), white when
/// the name is unknown.
pub fn dye_index(name: &str) -> u8 {
    crate::mobs::render::DYE_NAMES
        .iter()
        .position(|n| *n == name)
        .unwrap_or(0) as u8
}
impl Cushion {
    /// Vanilla `[width, height, eye_height]`.
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [1.0_f32, 0.25_f32, 0.25_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// `Entity.makeBoundingBox`: x and z half a block out, y to y + 0.25, or the
    /// `entity_size` answer while it holds.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [w, h, _] = self.dims();
        let half = f64::from(w) / 2.0;
        let p = self.position;
        (
            [p.x - half, p.y, p.z - half],
            [p.x + half, p.y + f64::from(h), p.z + half],
        )
    }
    /// The `DyeColor` name of the cushion.
    pub fn color_name(&self) -> &'static str {
        crate::mobs::render::DYE_NAMES[usize::from(self.color.min(15))]
    }
    /// `Cushion.getCushionItemStackWithData`: the matching coloured item.
    pub fn item(&self) -> String {
        format!("minecraft:{}_cushion", self.color_name())
    }
    /// `Cushion.getCushionItemStackWithData`: the coloured item with
    /// `DataComponents.CUSTOM_NAME` from `getCustomName`, as the item frame
    /// beside it does.
    pub fn item_stack_with_data(&self) -> ItemStack {
        let mut stack = ItemStack::new(&self.item(), 1);
        if let Some(name) = &self.custom_name {
            stack.data_mut().custom_name = Some(name.clone());
        }
        stack
    }
    /// `Cushion.interact`'s seat: the vehicle's PASSENGER attachment
    /// `(0, 0.25, 0)` less the player's own, `below`.
    pub fn seat(&self, below: f64) -> Vec3 {
        let y = self.position.y + 0.25 - below;
        Vec3::new(self.position.x, y, self.position.z)
    }
    /// `Entity.getDismountLocationForPassenger`: on top of the cushion.
    pub fn dismount(&self) -> Vec3 {
        Vec3::new(self.position.x, self.position.y + 0.25, self.position.z)
    }
}
impl ItemFrame {
    /// Vanilla `[width, height, eye_height]` (`EntityType.ITEM_FRAME`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.0_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// `ItemFrame.setItem`: the adopted stack holds one item. The caller owns
    /// the old map association, sounds and neighbour updates.
    pub fn set_item(&mut self, item: Option<ItemStack>) {
        self.item = item.map(|stack| ItemStack { count: 1, ..stack });
    }
    pub fn step(&self) -> [i32; 3] {
        [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ][usize::from(self.facing.min(5))]
    }
    pub fn kind(&self) -> &'static str {
        if self.glow {
            "minecraft:glow_item_frame"
        } else {
            "minecraft:item_frame"
        }
    }
    /// `ItemFrame.createBoundingBox`: a framed map spans the whole block, or the
    /// `entity_size` answer's box centered on the frame when a listener changed its size.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let s = self.step().map(f64::from);
        let c: [f64; 3] = std::array::from_fn(|i| f64::from(self.pos[i]) + 0.5 - s[i] * 0.46875);
        let [w, height, _] = self.dims();
        let vanilla = self.vanilla_dims();
        if w != vanilla[0] || height != vanilla[1] {
            let size = [f64::from(w), f64::from(height), f64::from(w)];
            return (
                std::array::from_fn(|i| c[i] - size[i] / 2.0),
                std::array::from_fn(|i| c[i] + size[i] / 2.0),
            );
        }
        let map = self.item.as_ref().and_then(|item| item.data()?.map_id);
        let width = if map.is_some() { 1.0 } else { 0.75 };
        let size: [f64; 3] = std::array::from_fn(|i| if s[i] != 0.0 { 0.0625 } else { width });
        (
            std::array::from_fn(|i| c[i] - size[i] / 2.0),
            std::array::from_fn(|i| c[i] + size[i] / 2.0),
        )
    }
    /// `ItemFrame.getFrameItemStackWithData`: `getFrameItemStack` (a glow
    /// frame's own item), then `DataComponents.CUSTOM_NAME` from
    /// `getCustomName`.
    pub fn item_stack_with_data(&self) -> ItemStack {
        let mut item_stack = ItemStack::new(self.kind(), 1);
        if let Some(name) = &self.custom_name {
            item_stack.data_mut().custom_name = Some(name.clone());
        }
        item_stack
    }
}
