use super::*;

/// Runs the instance's post-exit command in this terminal, if it has one, and waits for it.
fn after_exit(instance: &instances::Instance, vars: &[(&'static str, std::ffi::OsString)]) {
    let Some(mut cmd) =
        horizon_launcher::launch::after_exit(&instance.launch, &instance.home, vars)
    else {
        return;
    };
    match cmd.status() {
        Ok(s) if s.success() => {}
        Ok(s) => eprintln!("The post-exit command failed ({s})."),
        Err(e) => eprintln!("The post-exit command didn't run: {e}"),
    }
}

pub(super) struct Options {
    pub(super) allow_jar_downloads: bool,
    pub(super) version: Option<String>,
    pub(super) instance: Option<String>,
    pub(super) world: Option<String>,
    pub(super) creative: bool,
    pub(super) join: Option<String>,
    pub(super) server: Option<String>,
    pub(super) arg: Vec<String>,
    pub(super) account: Option<String>,
}
pub(super) fn run(options: Options) -> Result<i32, String> {
    let Options {
        allow_jar_downloads,
        version,
        instance,
        world,
        creative,
        join,
        server,
        arg,
        account,
    } = options;
    let instance = instances::for_launch(instance.as_deref())?;
    let play = |cmd, recheck| {
        horizon_launcher::launch::wrap(cmd, &instance.launch)
            .and_then(|cmd| attached_with_recheck(cmd, recheck))
    };
    if instance.java.is_some() {
        if version.is_some() || world.is_some() || join.is_some() || creative || account.is_some() {
            return Err(format!(
                "{} plays Minecraft: Java Edition: --version, --world, --creative, \
                         --join and --account are for Horizon instances.",
                instance.name
            ));
        }
        let server = server.map(|server| {
            let list = server_list::List::load(&instance.home);
            server_list::find(&list, &server).map_or(server, |(_, s)| s.ip)
        });
        let cmd = backend::java_game(&instance, server.as_deref(), &|line| eprintln!("{line}"));
        if let Some(e) = account::take_unsaved() {
            eprintln!("{e}");
        }
        let mut cmd = cmd?;
        cmd.args(arg);
        let vars = instance.vars(cmd.get_program());
        cmd.envs(vars.iter().map(|(k, v)| (k, v)));
        let started = std::time::Instant::now();
        let played = play(cmd, None);
        if let Err(e) = instances::record_play(&instance.id, started.elapsed()) {
            eprintln!("Play time not saved: {e}");
        }
        after_exit(&instance, &vars);
        return played;
    }
    // Who plays this launch; the accounts below choose it in memory only, for its
    // `--name` and look.
    let mut accounts = Accounts::load();
    let who = match account {
        Some(who) => Some(account::Player::Microsoft(
            accounts
                .find(&who)
                .ok_or_else(|| {
                    format!("No signed-in account {who}. See `horizon-launcher account`.")
                })?
                .uuid
                .clone(),
        )),
        None => None,
    };
    if let Some(who) = &who {
        accounts.play_as(account::store(), who.clone())?;
    }
    if version.is_none() {
        held_update::start_line(&instance)
            .iter()
            .for_each(|line| eprintln!("{line}"));
    }
    let tag = instance.resolve_version(version.as_deref())?;
    let (mut cmd, recheck) = backend::client_as_with_recheck(&tag, who.as_ref())?;
    instances::apply(&mut cmd, &instance)?;
    if let Some(code) = join {
        backend::join_friend(&mut cmd, &code)?;
    }
    if let Some(world) = world {
        cmd.arg("--world").arg(world);
    }
    if let Some(server) = server {
        let list = server_list::List::load(&instance.home);
        let ip = server_list::find(&list, &server).map_or(server, |(_, s)| s.ip);
        cmd.arg("--server").arg(ip);
    }
    if creative {
        cmd.arg("--creative");
    }
    cmd.args(arg);
    let started = std::time::Instant::now();
    if let Some(name) = accounts.name_arg() {
        cmd.arg("--name").arg(name);
    }
    cmd.envs(accounts.look_env());
    let vars = instance.vars(cmd.get_program());
    cmd.envs(vars.iter().map(|(k, v)| (k, v)));
    horizon_launcher::jars::prepare_launch(
        &mut cmd,
        &instance.launch,
        horizon_launcher::jars::Permission::headless(allow_jar_downloads),
    )
    .map_err(|error| error.to_string())?;
    let played = play(cmd, recheck);
    if let Err(e) = instances::record_play(&instance.id, started.elapsed()) {
        eprintln!("Play time not saved: {e}");
    }
    after_exit(&instance, &vars);
    played
}
pub(super) fn prepare(
    minecraft: Option<PathBuf>,
    download: bool,
    version: Option<String>,
) -> Result<i32, String> {
    // What Play would start: the selected instance's version (a Java one has none).
    let selected = instances::selected();
    let tag = match selected.java {
        None => selected.resolve_version(version.as_deref())?,
        Some(_) => backend::resolve_version(version.as_deref())?,
    };
    let minecraft = backend::minecraft_dir(minecraft)?;
    let from = if download {
        backend::MinecraftFrom::Mojang
    } else {
        backend::MinecraftFrom::Install
    };
    let (tag, native) = backend::prepare_target(&tag);
    let code = backend::prepare_job::attached(&tag, &minecraft, from)?;
    if code != 0 {
        return Ok(code);
    }
    if !backend::check_prepared(&tag) {
        return Err(trf(
                    "The preparation of {version} ended, but its files are still not ready, so the game can't start.",
                    &[("version", native.as_deref().unwrap_or(tag.as_str()))],
                ));
    }
    match &native {
        Some(build) => println!(
            "{}",
            trf(
                "{build} is prepared: it reads the prepared files of {tag}.",
                &[("build", build.as_str()), ("tag", tag.as_str())],
            )
        ),
        None => println!("{tag} is prepared."),
    }
    Ok(0)
}
pub(super) fn server(
    dir: Option<PathBuf>,
    version: Option<String>,
    accept_eula: bool,
    allow_jar_downloads: bool,
) -> Result<i32, String> {
    let tag = backend::resolve_version(version.as_deref())?;
    let dir = backend::server_dir(dir);
    // The server inherits this terminal, so typed lines reach its console.
    let mut cmd = backend::server(&tag, &dir, accept_eula)?;
    horizon_launcher::jars::prepare_launch(
        &mut cmd,
        &Default::default(),
        horizon_launcher::jars::Permission::headless(allow_jar_downloads),
    )
    .map_err(|error| error.to_string())?;
    attached(cmd)
}
