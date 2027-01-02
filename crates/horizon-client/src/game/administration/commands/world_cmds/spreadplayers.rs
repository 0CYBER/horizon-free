// `/spreadplayers` command execution.
impl Game<'_> {
    // ---- /spreadplayers -----------------------------------------------------------------------

    pub(super) fn cmd_spreadplayers(&mut self, ctx: &Context) -> R<i32> {
        let centre = self
            .position_arg(ctx, "center")
            .unwrap_or_else(|| self.source_position());
        let float = |name: &str| match ctx.get(name) {
            Some(Arg::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        let (spread, range) = (float("spreadDistance"), float("maxRange"));
        let respect = matches!(ctx.get("respectTeams"), Some(Arg::Bool(true)));
        let max_y = match ctx.get("maxHeight") {
            Some(Arg::Int(h)) => *h,
            _ => self.world.shape.max_y(),
        };
        let min_y = self.world.shape.min_y;
        if max_y < min_y {
            return Err(err(
                "commands.spreadplayers.failed.invalid.height",
                &[&max_y, &min_y],
            ));
        }
        let targets = super::without_knots(self.entities(ctx, "targets", false)?)?;
        if targets.is_empty() {
            return Err(err("argument.entity.notfound.entity", &[]));
        }
        // SpreadPlayersCommand.getNumberOfTeams and setPlayerPositions: one
        // position per entity, or per team with respectTeams. Every `Player`
        // (the one in place and a server's other players alike) is keyed by
        // `getTeam()`; a non-player and a team-less player share one.
        let team_of = |g: &mut Self, t: Target| -> Option<String> {
            if !matches!(t, Target::Player | Target::Guest(_)) {
                return None;
            }
            g.holder_name(t)
                .and_then(|h| g.score.board.players_team(&h).map(|x| x.name.clone()))
        };
        let count = if respect {
            let mut seen: Vec<Option<String>> = Vec::new();
            for &t in &targets {
                let team = team_of(self, t);
                if !seen.contains(&team) {
                    seen.push(team);
                }
            }
            seen.len()
        } else {
            targets.len()
        };
        let centre_f = [centre[0] as f32, centre[2] as f32];
        let (cx, cz) = (f64::from(centre_f[0]), f64::from(centre_f[1]));
        let (min_x, max_x) = (cx - range, cx + range);
        let (min_z, max_z) = (cz - range, cz + range);
        // Mth.nextDouble.
        let next = |g: &mut Self, lo: f64, hi: f64| {
            if lo >= hi {
                lo
            } else {
                g.world.random.next_double() * (hi - lo) + lo
            }
        };
        let mut points: Vec<[f64; 2]> = Vec::with_capacity(count);
        for _ in 0..count {
            let x = next(self, min_x, max_x);
            let z = next(self, min_z, max_z);
            points.push([x, z]);
        }
        let mut collisions = true;
        let mut min_distance = f64::from(f32::MAX);
        let mut iteration = 0;
        while iteration < 10_000 && collisions {
            collisions = false;
            min_distance = f64::from(f32::MAX);
            for i in 0..points.len() {
                let mut neighbours = 0;
                let mut avg = [0.0f64, 0.0f64];
                for j in 0..points.len() {
                    if i == j {
                        continue;
                    }
                    let (dx, dz) = (points[i][0] - points[j][0], points[i][1] - points[j][1]);
                    let dist = (dx * dx + dz * dz).sqrt();
                    min_distance = min_distance.min(dist);
                    if dist < spread {
                        neighbours += 1;
                        avg[0] += points[j][0] - points[i][0];
                        avg[1] += points[j][1] - points[i][1];
                    }
                }
                if neighbours > 0 {
                    avg[0] /= f64::from(neighbours);
                    avg[1] /= f64::from(neighbours);
                    let length = (avg[0] * avg[0] + avg[1] * avg[1]).sqrt();
                    if length > 0.0 {
                        points[i][0] -= avg[0] / length;
                        points[i][1] -= avg[1] / length;
                    } else {
                        points[i][0] = next(self, min_x, max_x);
                        points[i][1] = next(self, min_z, max_z);
                    }
                    collisions = true;
                }
                let p = &mut points[i];
                let before = *p;
                p[0] = if p[0] < min_x {
                    min_x
                } else if p[0] > max_x {
                    max_x
                } else {
                    p[0]
                };
                p[1] = if p[1] < min_z {
                    min_z
                } else if p[1] > max_z {
                    max_z
                } else {
                    p[1]
                };
                if before != *p {
                    collisions = true;
                }
            }
            if !collisions {
                for i in 0..points.len() {
                    if !self.spread_safe(points[i], max_y) {
                        points[i][0] = next(self, min_x, max_x);
                        points[i][1] = next(self, min_z, max_z);
                        collisions = true;
                    }
                }
            }
            iteration += 1;
        }
        if min_distance == f64::from(f32::MAX) {
            min_distance = 0.0;
        }
        let float = |v: f32| Text::literal(horizon_core::java_number::float_to_string(v));
        if iteration >= 10_000 {
            let key = if respect {
                "commands.spreadplayers.failed.teams"
            } else {
                "commands.spreadplayers.failed.entities"
            };
            return Err(text_error(
                key,
                &[
                    num(points.len()),
                    float(centre_f[0]),
                    float(centre_f[1]),
                    Text::literal(super::percent_f(min_distance, 2)),
                ],
            ));
        }
        // setPlayerPositions.
        let mut total = 0.0;
        let mut index = 0;
        let mut team_points: Vec<(Option<String>, usize)> = Vec::new();
        for &t in &targets {
            let i = if respect {
                let team = team_of(self, t);
                match team_points.iter().find(|(k, _)| *k == team) {
                    Some((_, i)) => *i,
                    None => {
                        team_points.push((team, index));
                        index += 1;
                        index - 1
                    }
                }
            } else {
                index += 1;
                index - 1
            };
            let p = points[i];
            let y = self
                .spread_spawn_y(p, max_y)
                .unwrap_or_else(|| max_y.saturating_add(1));
            let mut to = [p[0].floor() + 0.5, f64::from(y), p[1].floor() + 0.5];
            let mut skip = false;
            if mod_api::__private::listened(mod_api::HookId::SpreadPlayersTeleport)
                && let Some(entity) = self.network_entity_id(t)
                && let Some(from) = self.where_held(t, |g| g.target_position(t))
            {
                let mut moved = to;
                let uuid = match t {
                    Target::Player => self.lan_acting_uuid,
                    Target::Guest(conn) => self.command_guest(conn).map(|g| g.uuid),
                    _ => None,
                };
                self.native_spread_players_teleport(
                    self.dim.id(),
                    entity as u32,
                    uuid,
                    from,
                    &mut moved,
                    &mut skip,
                );
                if moved.iter().all(|v| v.is_finite()) {
                    to = moved;
                }
            }
            // `Entity.teleportTo` does nothing for a removed entity.
            if !skip
                && self.left_entity(t).is_none()
                && !self.teleport_across(
                    t,
                    self.source_level(),
                    to,
                    None,
                    false,
                    TeleportMotion::Stop,
                )?
            {
                // SpreadPlayersCommand passes resetCamera=true.
                self.teleport_to(t, to, None, false, true);
                self.teleport_stops(t);
            }
            let closest = points
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, q)| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt())
                .fold(f64::MAX, f64::min);
            total += closest;
        }
        let average = if targets.len() < 2 {
            0.0
        } else {
            total / targets.len() as f64
        };
        let key = if respect {
            "commands.spreadplayers.success.teams"
        } else {
            "commands.spreadplayers.success.entities"
        };
        self.feedback(Text::translate(
            key,
            &[
                num(points.len()),
                float(centre_f[0]),
                float(centre_f[1]),
                Text::literal(super::percent_f(average, 2)),
            ],
        ));
        Ok(points.len() as i32)
    }
    /// `SpreadPlayersCommand.Position.getSpawnY`.
    /// Vanilla's `Level.getBlockState` loads the candidate column during this scan.
    fn spread_spawn_y(&mut self, p: [f64; 2], max_y: i32) -> Option<i32> {
        let (x, z) = (p[0].floor() as i32, p[1].floor() as i32);
        let chunk = (x >> 4, z >> 4);
        if !horizon_client::streaming::chunk_pos_is_valid(chunk.0, chunk.1) {
            return None;
        }
        if !self.streaming.load_full_chunk(&mut self.world, chunk) {
            return None;
        }
        let air = |y: i32| {
            if !self.world.shape.contains_y(y) {
                return true;
            }
            let name: &str = &self.res.facts().get(self.world.block(x, y, z)).name;
            matches!(
                name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        };
        let mut y = max_y.min(self.world.shape.max_y()) + 1;
        let mut air2 = air(y);
        y -= 1;
        let mut air1 = air(y);
        while y > self.world.shape.min_y {
            y -= 1;
            let current = air(y);
            if !current && air1 && air2 {
                return Some(y + 1);
            }
            air2 = air1;
            air1 = current;
        }
        None
    }
    /// `SpreadPlayersCommand.Position.isSafe`.
    fn spread_safe(&mut self, p: [f64; 2], max_y: i32) -> bool {
        let Some(spawn_y) = self.spread_spawn_y(p, max_y) else {
            return false;
        };
        let y = spawn_y - 1;
        let (x, z) = (p[0].floor() as i32, p[1].floor() as i32);
        let name = self.res.facts().get(self.world.block(x, y, z)).name.clone();
        let teleportable = self
            .res
            .items()
            .block_tags
            .get("entities_can_teleport_to")
            .or_else(|| {
                self.res
                    .items()
                    .block_tags
                    .get("minecraft:entities_can_teleport_to")
            })
            .is_some_and(|set| {
                set.contains(&*name) || set.contains(name.trim_start_matches("minecraft:"))
            });
        spread_position_safe(&name, y, max_y, teleportable)
    }
}

/// `SpreadPlayersCommand.Position.isSafe`'s ground test: the spawn is below
/// `max_y`, the ground is not `liquid()` (water, lava and the bubble column,
/// `spawn_rules::liquid_block`), and it is in `entities_can_teleport_to`.
/// A data pack may add a liquid to that tag; vanilla still rejects it.
fn spread_position_safe(ground: &str, y: i32, max_y: i32, teleportable: bool) -> bool {
    y < max_y && !spawn_rules::liquid_block(ground) && teleportable
}
