//! Adjacent confirmations in a single control poll. Only the file contents go to workers.
//! A batch never crosses a tick, another command, or a second write for a player.
use crate::stats::{self, Stats};
use horizon_client::{
    advancements::Tree,
    control::Request,
    lan::{arrivals, guest::Guest, hub::Hub, playerdata, provenance::maybe_disk_codec},
    save,
};
use horizon_core::nbt::Tag;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Mutex, mpsc},
};

struct Confirmation {
    request: Request,
    uuid: u128,
    id: u128,
}

pub struct Batch(Vec<Confirmation>);

impl Batch {
    /// Leave the first unrelated request or duplicate in `next`. A retry has to see
    /// the first attempt's result, even if both were already waiting on the socket.
    /// A lone confirmation stays on the ordinary path, without starting a worker.
    pub fn take(
        hub: &Hub,
        first: Request,
        next: &mut Option<Request>,
        mut receive: impl FnMut() -> Option<Request>,
    ) -> Result<Self, Request> {
        let eligible = |request: &Request| {
            let args = request.line.trim().strip_prefix("player-confirm ")?;
            let (uuid, id) = arrivals::confirm_args(hub, args).ok()?;
            hub.imported_arrival(uuid, id).ok()?;
            Some((uuid, id))
        };
        let Some((uuid, id)) = eligible(&first) else {
            return Err(first);
        };
        let mut batch = vec![Confirmation {
            request: first,
            uuid,
            id,
        }];
        while batch.len() < 32 {
            *next = receive();
            let Some((uuid, id)) = next.as_ref().and_then(eligible) else {
                break;
            };
            if batch.iter().any(|c| c.uuid == uuid) {
                break;
            }
            batch.push(Confirmation {
                request: next.take().unwrap(),
                uuid,
                id,
            });
        }
        if batch.len() == 1 {
            Err(batch.pop().unwrap().request)
        } else {
            Ok(Self(batch))
        }
    }

    /// The caller drained previous autosaves. Recheck each held player after those
    /// completion hooks, then capture its disk representation on the server thread.
    pub fn prepare<'a>(
        self,
        hub: &Hub,
        tree: &Tree,
        statistics: impl Fn(u32) -> Option<&'a Stats>,
    ) -> Prepared {
        let mut jobs = Vec::new();
        let mut replies = Vec::with_capacity(self.0.len());
        let stopping = hub.transfers.as_ref().is_some_and(|t| t.stopping);
        for confirmation in self.0 {
            let Confirmation { uuid, id, .. } = confirmation;
            let (send, receive) = mpsc::channel();
            let name = if stopping {
                let _ = send.send(Err(arrivals::STOPPING.to_owned()));
                hub.guests
                    .iter()
                    .find(|g| g.uuid == uuid)
                    .map(|g| g.name.clone())
            } else {
                match hub.imported_arrival(uuid, id) {
                    Ok(i) => {
                        let guest = &hub.guests[i];
                        let tag =
                            maybe_disk_codec(hub.provenance_on(), || playerdata::player_tag(guest));
                        let progress = (!tree.list.is_empty())
                            .then(|| Progress::capture(tree, guest, statistics(guest.conn)));
                        jobs.push((
                            Snapshot {
                                uuid,
                                tag,
                                progress,
                            },
                            send,
                        ));
                        Some(guest.name.clone())
                    }
                    Err(error) => {
                        let _ = send.send(Err(error.to_owned()));
                        None
                    }
                }
            };
            replies.push((confirmation, name, receive));
        }
        Prepared { jobs, replies }
    }
}

type WriteResult = Result<(), String>;

pub struct Prepared {
    jobs: Vec<(Snapshot, mpsc::Sender<WriteResult>)>,
    replies: Vec<(Confirmation, Option<String>, mpsc::Receiver<WriteResult>)>,
}

impl Prepared {
    /// Complete in request order as soon as each player's files are durable. A slow
    /// later write doesn't delay the first reply. No worker outlives this control
    /// poll, even if a hook panics, so a retry or the next save cannot race a write.
    pub fn write(self, world: &Path, mut finish: impl FnMut(Written)) {
        let count = self.jobs.len();
        let queue = Mutex::new(self.jobs.into_iter());
        let work = || {
            loop {
                let Some((snapshot, done)) = queue.lock().unwrap().next() else {
                    break;
                };
                let _ = done.send(snapshot.write(world));
            }
        };
        std::thread::scope(|scope| {
            for i in 0..count.min(8) {
                if std::thread::Builder::new()
                    .name("horizon-arrival".into())
                    .spawn_scoped(scope, work)
                    .is_err()
                {
                    // A thread limit leaves the queue to the helpers already running.
                    if i == 0 {
                        work();
                    }
                    break;
                }
            }
            for (confirmation, name, receive) in self.replies {
                let result = receive.recv().expect("arrival writer stopped");
                finish(Written {
                    confirmation,
                    name,
                    result,
                });
            }
        });
    }
}

struct Snapshot {
    uuid: u128,
    tag: Tag,
    progress: Option<Progress>,
}

impl Snapshot {
    fn write(self, world: &Path) -> Result<(), String> {
        let path = playerdata::path(world, self.uuid);
        save::write_dat_durable(&path, self.tag)
            .map_err(|e| format!("{} is not saved: {e}", path.display()))?;
        if let Some(progress) = self.progress {
            let uuid = playerdata::uuid_ints(self.uuid);
            progress.write(|dir, json| {
                stats::write_player_json(&stats::player_json(world, dir, uuid), json)
            })?;
        }
        Ok(())
    }
}

pub struct Progress {
    advancements: Value,
    stats: Option<Value>,
}

impl Progress {
    pub fn capture(tree: &Tree, guest: &Guest, statistics: Option<&Stats>) -> Self {
        Self {
            advancements: guest
                .advancements
                .to_json(tree, horizon_world::DATA_VERSION),
            stats: statistics.map(Stats::to_json),
        }
    }

    pub fn write(self, write: impl Fn(&str, &Value) -> Result<(), String>) -> Result<(), String> {
        write("advancements", &self.advancements)?;
        if let Some(stats) = self.stats {
            write("stats", &stats)?;
        }
        Ok(())
    }
}

pub struct Written {
    confirmation: Confirmation,
    name: Option<String>,
    result: Result<(), String>,
}

impl Written {
    /// A failure leaves the guest held for another attempt. The caller runs the
    /// normal placement hooks before sending the reply, in control request order.
    pub fn finish(
        self,
        place: impl FnOnce(u128, u128, &str) -> Result<bool, String>,
        log: impl FnOnce(&str, &str),
    ) {
        let placed = self.result.and_then(|()| {
            place(
                self.confirmation.uuid,
                self.confirmation.id,
                self.name.as_deref().expect("saved guest"),
            )
        });
        let reply = match placed {
            Ok(announced) => json!({ "ok": true, "placed": true, "announced": announced }),
            Err(e) => json!({ "error": e }),
        };
        let request = self.confirmation.request;
        let args = request.line.trim().strip_prefix("player-confirm ").unwrap();
        let (level, line) =
            arrivals::request_log("player-confirm", self.name.as_deref(), args, &reply);
        log(level, &line);
        let _ = request.reply.send(reply.to_string());
    }
}
