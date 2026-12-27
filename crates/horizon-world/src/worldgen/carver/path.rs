//! A carver's walk from its origin chunk, kept to carve every chunk it crosses.
//!
//! The walk draws the same randoms whichever chunk it carves: the target only decides where each
//! tunnel is given up ([`can_reach`]) and which cells the ellipsoids along it take. So one walk
//! per origin is recorded, and [`CarverPath::carve`] applies the target's part.
use super::CarverError;
use horizon_core::{
    carving::{CarveError, CarverOutput, can_reach, carve_ellipsoid_with_budget},
    position::ChunkPos,
};

/// The candidate cells one carver may test in one chunk.
pub(super) const CELL_BUDGET: usize = 1 << 24;

/// The skip rule of a walk's ellipsoids.
#[derive(Clone, Copy)]
pub(super) enum Shape<'a> {
    Cave { floor: f64 },
    Canyon { width: &'a [f32], min_y: i32 },
}

/// What a carver's walk meets: one target chunk, or a [`Recorder`].
pub(super) trait Route {
    type Error;
    /// A tunnel starts. A tunnel split off another starts before that one's [`Self::leave`].
    fn enter(&mut self, thickness: f32);
    fn leave(&mut self);
    /// Whether the walk goes on at `x`/`z`, `remaining` steps before the tunnel's end.
    fn reaches(&mut self, x: f64, z: f64, remaining: i32, thickness: f32) -> bool;
    fn ellipsoid(
        &mut self,
        center: [f64; 3],
        horizontal: f64,
        vertical: f64,
        shape: Shape<'_>,
    ) -> Result<(), CarverError<Self::Error>>;
}

/// Carves one target chunk as the walk goes.
pub(super) struct Direct<'a, O> {
    pub(super) target: ChunkPos,
    pub(super) output: &'a mut O,
    pub(super) budget: usize,
}
impl<O: CarverOutput> Route for Direct<'_, O> {
    type Error = O::Error;
    fn enter(&mut self, _: f32) {}
    fn leave(&mut self) {}
    fn reaches(&mut self, x: f64, z: f64, remaining: i32, thickness: f32) -> bool {
        can_reach(self.target, x, z, 0, remaining, thickness)
    }
    #[inline]
    fn ellipsoid(
        &mut self,
        center: [f64; 3],
        horizontal: f64,
        vertical: f64,
        shape: Shape<'_>,
    ) -> Result<(), CarverError<O::Error>> {
        // Every column's middle is within 11 blocks of the chunk's (7.5 * sqrt(2)).
        let dx = center[0] - f64::from(self.target.x.wrapping_shl(4).wrapping_add(8));
        let dz = center[2] - f64::from(self.target.z.wrapping_shl(4).wrapping_add(8));
        let reach = 11. + horizontal.abs();
        if dx * dx + dz * dz > reach * reach {
            return Ok(());
        }
        let (target, output, budget) = (self.target, &mut *self.output, &mut self.budget);
        let carved: Result<(), CarveError<O::Error>> = match shape {
            Shape::Cave { floor } => carve_ellipsoid_with_budget(
                target,
                center,
                horizontal,
                vertical,
                output,
                |[x, y, z], _| y <= floor || x * x + y * y + z * z >= 1.,
                budget,
            ),
            Shape::Canyon { width, min_y } => carve_ellipsoid_with_budget(
                target,
                center,
                horizontal,
                vertical,
                output,
                |[x, y, z], by| {
                    let factor = width[by.wrapping_sub(min_y).wrapping_sub(1) as usize];
                    (x * x + z * z) * f64::from(factor) + y * y / 6. >= 1.
                },
                budget,
            ),
        };
        Ok(carved?)
    }
}

struct Ellipsoid {
    center: [f64; 3],
    horizontal: f64,
    vertical: f64,
    remaining: i32,
}

/// The blocks something can carve, along X and Z.
#[derive(Clone, Copy)]
struct Area {
    min: [f64; 2],
    max: [f64; 2],
}
impl Area {
    const NONE: Self = Self {
        min: [f64::INFINITY; 2],
        max: [f64::NEG_INFINITY; 2],
    };
    fn add(&mut self, other: Self) {
        for axis in 0..2 {
            self.min[axis] = self.min[axis].min(other.min[axis]);
            self.max[axis] = self.max[axis].max(other.max[axis]);
        }
    }
    fn around([x, _, z]: [f64; 3], horizontal: f64) -> Self {
        let radius = horizontal.abs() + 1.;
        if !(x.is_finite() && z.is_finite() && radius.is_finite()) {
            return Self {
                min: [f64::NEG_INFINITY; 2],
                max: [f64::INFINITY; 2],
            };
        }
        Self {
            min: [x - radius, z - radius],
            max: [x + radius, z + radius],
        }
    }
    fn touches(&self, chunk: ChunkPos) -> bool {
        [chunk.x, chunk.z].into_iter().enumerate().all(|(axis, c)| {
            let start = f64::from(c.wrapping_shl(4));
            self.max[axis] >= start && self.min[axis] <= start + 16.
        })
    }
}

struct Tunnel {
    ellipsoids: std::ops::Range<usize>,
    /// The first tunnel after this one that didn't split off it.
    next: usize,
    thickness: f32,
    floor: f64,
    /// What this tunnel and the ones split off it carve.
    area: Area,
}

/// One carver's walk from one origin chunk.
pub(super) struct CarverPath {
    ellipsoids: Box<[Ellipsoid]>,
    tunnels: Box<[Tunnel]>,
    /// A canyon's width factors and the Y they start at.
    canyon: Option<(Box<[f32]>, i32)>,
    area: Area,
}
impl CarverPath {
    /// Carve what the walk takes from `target`.
    pub(super) fn carve<O: CarverOutput>(
        &self,
        target: ChunkPos,
        output: &mut O,
    ) -> Result<(), CarverError<O::Error>> {
        if !self.area.touches(target) {
            return Ok(());
        }
        let mut route = Direct {
            target,
            output,
            budget: CELL_BUDGET,
        };
        let mut index = 0;
        while let Some(tunnel) = self.tunnels.get(index) {
            index = if tunnel.area.touches(target) && self.follow(tunnel, &mut route)? {
                index + 1
            } else {
                tunnel.next
            };
        }
        Ok(())
    }
    /// Whether the walk got to the tunnel's end, and so to the tunnels split off there.
    fn follow<R: Route>(
        &self,
        tunnel: &Tunnel,
        route: &mut R,
    ) -> Result<bool, CarverError<R::Error>> {
        let shape = match &self.canyon {
            Some((width, min_y)) => Shape::Canyon {
                width,
                min_y: *min_y,
            },
            None => Shape::Cave {
                floor: tunnel.floor,
            },
        };
        for step in &self.ellipsoids[tunnel.ellipsoids.clone()] {
            let [x, _, z] = step.center;
            if !route.reaches(x, z, step.remaining, tunnel.thickness) {
                return Ok(false);
            }
            route.ellipsoid(step.center, step.horizontal, step.vertical, shape)?;
        }
        Ok(true)
    }
}

/// A walk needs more memory than its [`Recorder`] may take.
#[derive(Debug)]
pub(super) struct TooLong;

/// Keeps a walk that no target cuts short.
pub(super) struct Recorder {
    /// The bytes the walk may still take.
    room: usize,
    ellipsoids: Vec<Ellipsoid>,
    tunnels: Vec<Tunnel>,
    /// The tunnels entered and not left.
    open: Vec<usize>,
    canyon: Option<(Box<[f32]>, i32)>,
    remaining: i32,
}
impl Recorder {
    pub(super) fn new(room: usize) -> Self {
        Self {
            room,
            ellipsoids: Vec::new(),
            tunnels: Vec::new(),
            open: Vec::new(),
            canyon: None,
            remaining: 0,
        }
    }
    /// The walk and the bytes left. No walk when it carves nothing.
    pub(super) fn finish(self) -> (Option<CarverPath>, usize) {
        let mut area = Area::NONE;
        for tunnel in &self.tunnels {
            area.add(tunnel.area);
        }
        let path = (!self.ellipsoids.is_empty()).then(|| CarverPath {
            ellipsoids: self.ellipsoids.into(),
            tunnels: self.tunnels.into(),
            canyon: self.canyon,
            area,
        });
        (path, self.room)
    }
}
impl Route for Recorder {
    type Error = TooLong;
    fn enter(&mut self, thickness: f32) {
        self.room = self.room.saturating_sub(size_of::<Tunnel>());
        self.open.push(self.tunnels.len());
        let start = self.ellipsoids.len();
        self.tunnels.push(Tunnel {
            ellipsoids: start..start,
            next: 0,
            thickness,
            floor: 0.,
            area: Area::NONE,
        });
    }
    fn leave(&mut self) {
        let Some(index) = self.open.pop() else {
            return;
        };
        self.tunnels[index].next = self.tunnels.len();
        let area = self.tunnels[index].area;
        if let Some(&parent) = self.open.last() {
            self.tunnels[parent].area.add(area);
        }
    }
    fn reaches(&mut self, _: f64, _: f64, remaining: i32, _: f32) -> bool {
        self.remaining = remaining;
        true
    }
    fn ellipsoid(
        &mut self,
        center: [f64; 3],
        horizontal: f64,
        vertical: f64,
        shape: Shape<'_>,
    ) -> Result<(), CarverError<Self::Error>> {
        let width = match shape {
            Shape::Canyon { width, .. } if self.canyon.is_none() => size_of_val(width),
            _ => 0,
        };
        self.room = (self.room)
            .checked_sub(size_of::<Ellipsoid>() + width)
            .ok_or(CarveError::Output(TooLong))?;
        self.ellipsoids.push(Ellipsoid {
            center,
            horizontal,
            vertical,
            remaining: self.remaining,
        });
        let end = self.ellipsoids.len();
        // An open tunnel carves nothing more once another split off it.
        if let Some(&index) = self.open.last() {
            let tunnel = &mut self.tunnels[index];
            tunnel.ellipsoids.end = end;
            tunnel.area.add(Area::around(center, horizontal));
            match shape {
                Shape::Cave { floor } => tunnel.floor = floor,
                Shape::Canyon { width, min_y } => {
                    self.canyon.get_or_insert_with(|| (width.into(), min_y));
                }
            }
        }
        Ok(())
    }
}
