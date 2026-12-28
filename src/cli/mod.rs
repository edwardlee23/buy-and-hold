//! bnh, the command-line tool: lists the games, one game, the playtime, a backup and the
//! accounts, read from what the app keeps. It opens the data read-only, never goes online and
//! never changes anything; the lists are chosen, sorted and filtered by the app's own code. The
//! only file it writes is the new one that --out names.
//!
//! Exit codes: 0 done (also when the reader of the output stops early), 1 failed, 2 wrong usage.
//! Messages go to the error output.

mod output;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

use crate::app::App;
use crate::app::columns::{COLUMNS, column_label, default_key};
use crate::app::format::{Pending, cell_texts, format_cents};
use crate::app::stats::Unlocks;
use crate::env::{AppEnv, EnvProblem};
use crate::history::{Bar, Period, PricePoint, Recent, YearPlay};
use crate::i18n::{Lang, join, set_lang};
use crate::model::{Filter, GameRow, SortField, SortKey};
use crate::my_tags::key;
use crate::notes::stars;
use crate::region::Region;
use crate::settings::CollectionChoice;
use crate::steam::paths::Account;
use crate::t;
use output::{Cell, csv_line, escape_json_controls, fit, one_line, table};

/// The version of the JSON output; it goes up only for a change that breaks readers.
const SCHEMA: u32 = 1;

/// The widest a name and the tags are in a table.
const NAME_WIDTH: usize = 40;
const TAGS_WIDTH: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    List,
    Show,
    Stats,
    Export,
    Accounts,
}

impl Command {
    const ALL: [Command; 5] = [
        Command::List,
        Command::Show,
        Command::Stats,
        Command::Export,
        Command::Accounts,
    ];

    fn name(self) -> &'static str {
        match self {
            Command::List => "list",
            Command::Show => "show",
            Command::Stats => "stats",
            Command::Export => "export",
            Command::Accounts => "accounts",
        }
    }
}

/// An option: its name, whether a value follows it, and the commands it is for.
struct Spec {
    name: &'static str,
    value: bool,
    commands: &'static [Command],
}

const LIST: &[Command] = &[Command::List];
/// Every command that shows data of one account.
const OF_ACCOUNT: &[Command] = &[Command::List, Command::Show, Command::Stats];
const PRINTED: &[Command] = &[
    Command::List,
    Command::Show,
    Command::Stats,
    Command::Accounts,
];

const OPTIONS: [Spec; 23] = [
    spec("view", true, LIST),
    spec("collection", true, LIST),
    spec("wishlist", false, LIST),
    spec("library", false, LIST),
    spec("no-filter", false, LIST),
    spec("sort", true, LIST),
    spec("tag", true, LIST),
    spec("my-tag", true, LIST),
    spec("all-tags", false, LIST),
    spec("unplayed", false, LIST),
    spec("installed", false, LIST),
    spec("at-target", false, LIST),
    spec("queue", false, LIST),
    spec("min-rating", true, LIST),
    spec("limit", true, LIST),
    spec("period", true, &[Command::Stats]),
    spec("out", true, &Command::ALL),
    spec("account", true, OF_ACCOUNT),
    spec("json", false, PRINTED),
    spec("csv", false, PRINTED),
    spec("lang", true, &Command::ALL),
    spec("help", false, &Command::ALL),
    spec("version", false, &Command::ALL),
];

const fn spec(name: &'static str, value: bool, commands: &'static [Command]) -> Spec {
    Spec {
        name,
        value,
        commands,
    }
}

/// The options that may be given more than once: their values are collected.
const REPEATABLE: [&str; 3] = ["sort", "tag", "my-tag"];

/// Only one of these chooses the list.
const CHOICES: [&str; 3] = ["collection", "library", "wishlist"];

#[derive(Default)]
struct Options {
    command: Option<Command>,
    appid: Option<u32>,
    /// The options given, in order, to check what goes with what.
    given: Vec<&'static str>,
    view: Option<String>,
    collection: Option<String>,
    wishlist: bool,
    library: bool,
    no_filter: bool,
    sort: Vec<SortKey>,
    tags: Vec<String>,
    my_tags: Vec<String>,
    all_tags: bool,
    unplayed: bool,
    installed: bool,
    at_target: bool,
    queue: bool,
    min_rating: Option<u8>,
    limit: Option<usize>,
    period: Option<Period>,
    out: Option<PathBuf>,
    account: Option<String>,
    json: bool,
    csv: bool,
    lang: Option<Lang>,
    help: bool,
    version: bool,
}

enum Failure {
    /// Wrong usage: exit code 2.
    Usage(String),
    /// Could not be done: exit code 1.
    Run(String),
    /// Writing the output failed; a reader that stopped reading is not a failure.
    Output(io::Error),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Output(e)
    }
}

fn usage(message: String) -> Failure {
    Failure::Usage(message)
}

/// Runs bnh with args as the system gives them (the program's own name first) in env, and
/// returns the exit code.
pub fn run(
    args: impl Iterator<Item = OsString>,
    env: AppEnv,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    run_in(args, (env, Vec::new()), out, err)
}

/// As run, with the problems found while looking up env (AppEnv::system): they are said only by
/// a command that reads the data, in its language, and only when the app's own messages do not
/// say them already.
pub fn run_in(
    args: impl Iterator<Item = OsString>,
    (env, problems): (AppEnv, Vec<EnvProblem>),
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let result = parse(args.skip(1))
        .and_then(|o| execute(&o, env, &problems, out, err))
        .and_then(|()| out.flush().map_err(Failure::from));
    // Nothing more can be done when the error output fails too.
    match result {
        Ok(()) => 0,
        Err(Failure::Output(e)) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(Failure::Output(e)) => {
            let _ = writeln!(err, "{}", t!("cli.write_failed", error = e));
            1
        }
        Err(Failure::Run(message)) => {
            let _ = writeln!(err, "{}", one_line(&message));
            1
        }
        Err(Failure::Usage(message)) => {
            let _ = writeln!(err, "{}\n{}", one_line(&message), t!("cli.see_help"));
            2
        }
    }
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Options, Failure> {
    let mut o = Options::default();
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy().into_owned();
        let option = match text.as_str() {
            "-h" => Some(("help", None)),
            _ => text
                .strip_prefix("--")
                .map(|rest| match rest.split_once('=') {
                    Some((name, value)) => (name, Some(OsString::from(value))),
                    None => (rest, None),
                }),
        };
        let Some((name, inline)) = option else {
            positional(&mut o, &text)?;
            continue;
        };
        let spec = (OPTIONS.iter().find(|s| s.name == name))
            .ok_or_else(|| usage(t!("cli.unknown_option", option = text)))?;
        let shown = format!("--{}", spec.name);
        if o.given.contains(&spec.name) && !REPEATABLE.contains(&spec.name) {
            return Err(usage(t!("cli.repeated", option = shown)));
        }
        o.given.push(spec.name);
        let value = match (spec.value, inline) {
            (true, Some(v)) => v,
            (true, None) => {
                (args.next()).ok_or_else(|| usage(t!("cli.missing_value", option = shown)))?
            }
            (false, None) => OsString::new(),
            (false, Some(_)) => return Err(usage(t!("cli.no_value", option = shown))),
        };
        set_option(&mut o, spec.name, value, &shown)?;
    }
    check(&o)?;
    Ok(o)
}

/// The command, or what follows it.
fn positional(o: &mut Options, text: &str) -> Result<(), Failure> {
    match o.command {
        None => {
            let command = Command::ALL.into_iter().find(|c| c.name() == text);
            o.command =
                Some(command.ok_or_else(|| usage(t!("cli.unknown_command", command = text)))?);
        }
        Some(Command::Show) if o.appid.is_none() => {
            let appid = text.parse::<u32>().ok().filter(|&id| id > 0);
            o.appid = Some(appid.ok_or_else(|| usage(t!("cli.bad_appid", value = text)))?);
        }
        Some(_) => return Err(usage(t!("cli.extra_argument", argument = text))),
    }
    Ok(())
}

fn set_option(o: &mut Options, name: &str, value: OsString, shown: &str) -> Result<(), Failure> {
    let text = value.to_string_lossy().into_owned();
    let bad = || usage(t!("cli.bad_value", option = shown, value = text));
    match name {
        "view" => o.view = Some(text.clone()),
        "collection" => o.collection = Some(text.clone()),
        "wishlist" => o.wishlist = true,
        "library" => o.library = true,
        "no-filter" => o.no_filter = true,
        "sort" => {
            let key = sort_key(&text).ok_or_else(bad)?;
            if o.sort.iter().any(|k| k.field == key.field) {
                return Err(usage(t!("cli.sort_repeated", value = text)));
            }
            o.sort.push(key);
        }
        "tag" => o.tags.push(text.clone()),
        "my-tag" => o.my_tags.push(text.clone()),
        "all-tags" => o.all_tags = true,
        "unplayed" => o.unplayed = true,
        "installed" => o.installed = true,
        "at-target" => o.at_target = true,
        "queue" => o.queue = true,
        "min-rating" => {
            let n = text.trim().parse::<u8>().ok().filter(|n| *n <= 100);
            o.min_rating = Some(n.ok_or_else(bad)?);
        }
        "limit" => {
            let n = text.trim().parse::<usize>().ok().filter(|n| *n > 0);
            o.limit = Some(n.ok_or_else(bad)?);
        }
        "period" => o.period = Some(period(&text).ok_or_else(bad)?),
        "out" => o.out = Some(PathBuf::from(value)),
        "account" => o.account = Some(text.clone()),
        "json" => o.json = true,
        "csv" => o.csv = true,
        "lang" => {
            let lang = Lang::ALL
                .into_iter()
                .find(|l| l.code().eq_ignore_ascii_case(text.trim()));
            let lang = lang.ok_or_else(bad)?;
            // At once, so the messages after it are in that language too.
            set_lang(lang);
            o.lang = Some(lang);
        }
        "help" => o.help = true,
        _ => o.version = true,
    }
    Ok(())
}

/// What goes with what, once all is read.
fn check(o: &Options) -> Result<(), Failure> {
    if o.help || o.version {
        return Ok(());
    }
    let command = o.command.ok_or_else(|| usage(t!("cli.no_command")))?;
    if let Some(name) = (o.given.iter()).find(|n| {
        let spec = OPTIONS.iter().find(|s| s.name == **n);
        spec.is_some_and(|s| !s.commands.contains(&command))
    }) {
        return Err(usage(t!(
            "cli.not_for_command",
            option = format!("--{name}"),
            command = command.name()
        )));
    }
    let pairs = [("json", "csv")].into_iter().chain(
        CHOICES
            .iter()
            .enumerate()
            .flat_map(|(i, a)| CHOICES[i + 1..].iter().map(move |b| (*a, *b))),
    );
    for (a, b) in pairs {
        if o.given.contains(&a) && o.given.contains(&b) {
            return Err(usage(t!(
                "cli.together",
                first = format!("--{a}"),
                second = format!("--{b}")
            )));
        }
    }
    match command {
        Command::Show if o.appid.is_none() => Err(usage(t!("cli.missing_appid"))),
        Command::Export if o.out.is_none() => Err(usage(t!("cli.missing_out"))),
        _ => Ok(()),
    }
}

/// The columns --sort takes: those of the table, and two that only sort.
fn sort_fields() -> impl Iterator<Item = (&'static str, SortField)> {
    let columns = COLUMNS.into_iter().filter_map(|c| Some((c.id, c.field?)));
    columns.chain([
        ("reviews", SortField::ReviewCount),
        ("wishlist_added", SortField::WishlistAdded),
    ])
}

/// column, column:asc or column:desc; without a direction, the one the app gives a new level.
fn sort_key(text: &str) -> Option<SortKey> {
    let (id, direction) = match text.split_once(':') {
        Some((id, d)) => (id, Some(d)),
        None => (text, None),
    };
    let field = sort_fields().find(|(c, _)| *c == id)?.1;
    let descending = match direction {
        None => default_key(field).descending,
        Some("asc") => false,
        Some("desc") => true,
        Some(_) => return None,
    };
    Some(SortKey { field, descending })
}

fn period(text: &str) -> Option<Period> {
    match text {
        "days30" => Some(Period::Days30),
        "days90" => Some(Period::Days90),
        "year" => Some(Period::Year),
        "all" => Some(Period::All),
        _ if text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().ok().map(Period::Calendar)
        }
        _ => None,
    }
}

fn period_id(p: Period) -> String {
    match p {
        Period::Days30 => "days30".into(),
        Period::Days90 => "days90".into(),
        Period::Year => "year".into(),
        Period::All => "all".into(),
        Period::Calendar(year) => format!("{year:04}"),
    }
}

fn execute(
    o: &Options,
    env: AppEnv,
    problems: &[EnvProblem],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    if o.help {
        return write_lines(out, &help().lines().map(str::to_owned).collect::<Vec<_>>());
    }
    if o.version {
        return write_lines(out, &[format!("bnh {}", env!("CARGO_PKG_VERSION"))]);
    }
    let Some(command) = o.command else {
        return Ok(());
    };
    let (mut app, saved_account) = App::load_with_saved_account(env).map_err(Failure::Run)?;
    // The app's own messages were written in the saved language: compared in that language, the
    // problems they already say are left out, and the rest are said in the language asked for.
    let known = app.problems();
    let new: Vec<&EnvProblem> = (problems.iter())
        .filter(|p| !known.contains(&p.to_string()))
        .collect();
    // The settings set the app's language; the option wins.
    if let Some(lang) = o.lang {
        app.use_lang(lang);
    }
    warn(err, new.into_iter().map(ToString::to_string));
    if let Some(name) = &o.account {
        let id = find_account(app.accounts(), name).map_err(|e| with_problems(&app, err, e))?;
        app.use_account(id);
    } else if OF_ACCOUNT.contains(&command) {
        // Before anything else, as a command that fails may do so because of it.
        warn(err, app.replaced_account_note(saved_account));
    }
    match out_path(o).filter(|_| command != Command::Export) {
        None => dispatch(command, &mut app, o, out, err),
        // Printed into memory first: a command that fails leaves no file.
        Some(path) => {
            let mut text = Vec::new();
            dispatch(command, &mut app, o, &mut text, err)?;
            app.write_output(&path, text).map_err(Failure::Run)?;
            write_lines(out, &[t!("cli.written", path = path.display())])
        }
    }
}

fn dispatch(
    command: Command,
    app: &mut App,
    o: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    match command {
        Command::List => list(app, o, out, err),
        Command::Show => show(app, o, out, err),
        Command::Stats => stats(app, o, out, err),
        Command::Export => export(app, o, out, err),
        Command::Accounts => accounts(app, o, out, err),
    }
}

/// The file of --out as a whole path, so a message names it wherever bnh was started.
fn out_path(o: &Options) -> Option<PathBuf> {
    let given = o.out.clone()?;
    Some(std::path::absolute(&given).unwrap_or(given))
}

fn help() -> String {
    let columns: Vec<String> = sort_fields().map(|(id, _)| id.to_owned()).collect();
    t!("cli.usage", columns = columns.join(", "))
}

/// Text for a terminal, one line per item. Every line goes through one_line: a game's name, a
/// note or a collection name could hold a line break or an escape sequence that changes the
/// terminal.
fn write_lines(out: &mut dyn Write, lines: &[String]) -> Result<(), Failure> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&one_line(line));
        text.push('\n');
    }
    out.write_all(text.as_bytes())?;
    Ok(())
}

/// Messages that do not stop the command; the error output may be gone too, which is ignored.
fn warn(err: &mut dyn Write, lines: impl IntoIterator<Item = String>) {
    for line in lines {
        let _ = writeln!(err, "{}", one_line(&line));
    }
}

/// Says what went wrong while reading before a failure: what was not found may be in a file that
/// could not be read. Not what the failure itself says.
fn with_problems(app: &App, err: &mut dyn Write, failure: Failure) -> Failure {
    let mut problems = app.problems();
    if let Failure::Run(why) = &failure {
        problems.retain(|p| p != why);
    }
    warn(err, problems);
    failure
}

/// Ends the command when there is a problem: what it would print is not right.
fn fail_on(problem: Option<String>, app: &App, err: &mut dyn Write) -> Result<(), Failure> {
    problem.map_or(Ok(()), |why| {
        Err(with_problems(app, err, Failure::Run(why)))
    })
}

/// An account by its ID or SteamID64, else by its name ignoring case. The IDs come first: the
/// message for a name that several have says to use one, so it has to work whatever the names are.
fn find_account(accounts: &[Account], wanted: &str) -> Result<u32, Failure> {
    let wanted = wanted.trim();
    if let Some(a) = (accounts.iter())
        .find(|a| a.account_id.to_string() == wanted || a.steamid64.to_string() == wanted)
    {
        return Ok(a.account_id);
    }
    let found: Vec<&Account> = accounts
        .iter()
        .filter(|a| a.persona_name.trim().to_lowercase() == wanted.to_lowercase())
        .collect();
    match found[..] {
        [a] => Ok(a.account_id),
        [] => Err(Failure::Run(t!("cli.account_not_found", account = wanted))),
        _ => {
            let ids: Vec<String> = found.iter().map(|a| a.account_id.to_string()).collect();
            Err(Failure::Run(t!(
                "cli.account_ambiguous",
                account = wanted,
                ids = join(&ids)
            )))
        }
    }
}

/// The view's name as saved: the exact name, else the only one that differs just in case.
fn view_name(app: &App, wanted: &str) -> Result<String, Failure> {
    let views = &app.settings().views;
    let exact = views.iter().find(|v| v.name == wanted);
    let folded: Vec<_> = (views.iter())
        .filter(|v| v.name.to_lowercase() == wanted.trim().to_lowercase())
        .collect();
    match (exact, &folded[..]) {
        (Some(v), _) | (None, &[v]) => Ok(v.name.clone()),
        (None, []) => Err(Failure::Run(t!("view.not_found", name = wanted))),
        (None, _) => {
            let names: Vec<String> = folded.iter().map(|v| v.name.clone()).collect();
            Err(Failure::Run(t!(
                "cli.view_ambiguous",
                name = wanted,
                views = join(&names)
            )))
        }
    }
}

/// A collection by its ID, else by its name ignoring case and the spaces around it; a name that
/// several have needs the ID.
fn collection_id(app: &App, wanted: &str) -> Result<String, Failure> {
    let cols = app.collections();
    if let Some(c) = cols.iter().find(|c| c.id == wanted) {
        return Ok(c.id.clone());
    }
    let key = wanted.trim().to_lowercase();
    let named: Vec<_> = cols
        .iter()
        .filter(|c| c.name.trim().to_lowercase() == key)
        .collect();
    match &named[..] {
        [c] => Ok(c.id.clone()),
        [] => Err(Failure::Run(t!("cli.collection_not_found", name = wanted))),
        _ => {
            let ids: Vec<String> = named.iter().map(|c| c.id.clone()).collect();
            Err(Failure::Run(t!(
                "cli.collection_ambiguous",
                name = wanted,
                ids = join(&ids)
            )))
        }
    }
}

/// The app's current state, then each option given in place of its own part.
fn apply_options(app: &mut App, o: &Options) -> Result<(), Failure> {
    if let Some(view) = &o.view {
        let name = view_name(app, view)?;
        app.switch_view(&name).map_err(Failure::Run)?;
    }
    let collection = match &o.collection {
        Some(name) => Some(CollectionChoice::One(collection_id(app, name)?)),
        None if o.library => Some(CollectionChoice::Library),
        None if o.wishlist => Some(CollectionChoice::Wishlist),
        // Only games on the wishlist have prices; any other list would be empty.
        None if o.at_target && o.view.is_none() => Some(CollectionChoice::Wishlist),
        None => None,
    };
    let mut tag_ids = Vec::new();
    let mut unknown = Vec::new();
    for name in &o.tags {
        match app.tag_id(name) {
            Some(id) => tag_ids.push(id),
            None => unknown.push(name.clone()),
        }
    }
    // Two names of one tag, such as in two languages.
    tag_ids.sort_unstable();
    tag_ids.dedup();
    if !unknown.is_empty() {
        return Err(Failure::Run(t!(
            "cli.tags_not_found",
            tags = join(&unknown)
        )));
    }
    let own = app.my_tag_keys();
    let mut my_tags = o.my_tags.clone();
    my_tags.retain(|name| !own.contains(&key(name)));
    if !my_tags.is_empty() {
        return Err(Failure::Run(t!("my_tags.not_found", tags = join(&my_tags))));
    }
    let s = app.settings_mut();
    if o.no_filter {
        s.filter = Filter::default();
    }
    if let Some(c) = collection {
        s.collection = c;
    }
    if !o.sort.is_empty() {
        s.sort.clone_from(&o.sort);
    } else if o.queue && o.view.is_none() {
        s.sort = vec![default_key(SortField::Queue)];
    }
    let f = &mut s.filter;
    if !o.tags.is_empty() {
        f.tag_excluded.retain(|id| !tag_ids.contains(id));
        f.tag_ids = tag_ids;
        f.tags_all = o.all_tags;
    }
    if !o.my_tags.is_empty() {
        let wanted: Vec<String> = o.my_tags.iter().map(|name| key(name)).collect();
        f.my_tags_excluded
            .retain(|name| !wanted.contains(&key(name)));
        f.my_tags.clone_from(&o.my_tags);
        f.my_tags_all = o.all_tags;
    }
    // Without any tag given, it is about those of the view.
    if o.all_tags && o.tags.is_empty() && o.my_tags.is_empty() {
        f.tags_all = true;
        f.my_tags_all = true;
    }
    f.unplayed_only |= o.unplayed;
    f.installed_only |= o.installed;
    f.at_target_only |= o.at_target;
    f.queued_only |= o.queue;
    if let Some(n) = o.min_rating {
        f.min_rating = Some(n);
    }
    app.rebuild();
    Ok(())
}

fn list(
    app: &mut App,
    o: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    // First, as without an account no collection or tag is found either.
    fail_on(app.account_problem(), app, err)?;
    apply_options(app, o).map_err(|e| with_problems(app, err, e))?;
    fail_on(
        (app.choice_problem())
            .or_else(|| app.members_problem())
            .or_else(|| app.filter_problem())
            .or_else(|| app.limit_problem(o.limit?)),
        app,
        err,
    )?;
    // A list asked for is not the saved one, so what became of that does not matter.
    let asked = o.view.is_some() || o.at_target || CHOICES.iter().any(|c| o.given.contains(c));
    let notes = [
        (!asked).then(|| app.replaced_choice_note()).flatten(),
        app.hidden_note(),
        app.members_note(),
        app.order_note(),
        app.filter_note(),
        app.players_note(),
        app.updates_note(),
        app.targets_note(),
    ];
    let mut rows = app.shown_rows();
    rows.truncate(o.limit.unwrap_or(usize::MAX));
    let notes = (notes.into_iter().flatten())
        .chain(app.values_notes(&rows))
        .chain(app.hidden_notes());
    warn(err, app.problems().into_iter().chain(notes));
    if o.json {
        let games: Vec<Game> = rows.iter().map(|r| Game::of(r)).collect();
        return write_json(
            out,
            &GamesOut {
                schema: SCHEMA,
                games,
            },
        );
    }
    if o.csv {
        return write_csv(out, &rows);
    }
    let mut lines = game_table(&rows);
    lines.push(app.count(rows.len()));
    write_lines(out, &lines)
}

/// The columns of the table, by their ids in the app; price and discount only for a list with
/// prices, players only when the app has fetched some within a day, the user's own tags only when a
/// game has one.
fn game_table(rows: &[&GameRow]) -> Vec<String> {
    let mut ids = vec!["name", "score", "tags", "rating"];
    if rows.iter().any(|r| r.players.is_some()) {
        ids.push("players");
    }
    ids.extend(["released", "playtime", "last_played", "status"]);
    if rows.iter().any(|r| r.note.finished_day().is_some()) {
        ids.push("finished_on");
    }
    if rows.iter().any(|r| !r.my_tags.is_empty()) {
        ids.push("my_tags");
    }
    if rows.iter().any(|r| r.price_wanted) {
        ids.extend(["price", "discount"]);
    }
    if rows.iter().any(|r| r.queue.is_some()) {
        ids.push("queue");
    }
    let index = |id: &str| COLUMNS.iter().position(|c| c.id == id).unwrap_or(0);
    let mut header = vec!["AppID".to_owned()];
    header.extend(ids.iter().map(|id| column_label(COLUMNS[index(id)].id)));
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            // Without a worker nothing is on its way: what is missing is no data.
            let texts = cell_texts(r, Pending::default());
            let mut line = vec![r.appid.to_string()];
            for id in &ids {
                // cell_texts leaves out the thumbnail, the first column.
                let text = &texts[index(id) - 1];
                line.push(match *id {
                    "name" => fit(text, NAME_WIDTH),
                    "tags" | "my_tags" => fit(text, TAGS_WIDTH),
                    _ => text.clone(),
                });
            }
            line
        })
        .collect();
    let mut right = vec![true];
    right.extend(ids.iter().map(|id| {
        matches!(
            *id,
            "score" | "players" | "playtime" | "price" | "discount" | "queue"
        )
    }));
    table(&header, &cells, &right)
}

#[derive(Serialize)]
struct GamesOut<'a> {
    schema: u32,
    games: Vec<Game<'a>>,
}

/// A game in JSON and CSV: field names in English whatever the language, numbers as they are
/// kept (minutes, Unix seconds, hundredths of the store region's currency), null without data.
#[derive(Serialize)]
struct Game<'a> {
    appid: u32,
    name: Option<&'a str>,
    score: Option<f64>,
    tags: Vec<&'a str>,
    rating_percent: Option<u32>,
    review_count: Option<u32>,
    updated_at: Option<i64>,
    release_date: Option<&'a str>,
    released_at: Option<i64>,
    playtime_minutes: u32,
    recent_minutes: Option<u32>,
    last_played_at: Option<i64>,
    achievements_unlocked: Option<u32>,
    achievements_total: Option<u32>,
    status: Option<&'static str>,
    my_rating: Option<u8>,
    note: Option<&'a str>,
    price_cents: Option<u64>,
    original_price_cents: Option<u64>,
    discount_percent: Option<u8>,
    region: Option<&'static str>,
    players: Option<u32>,
    /// Some of recent_minutes may be from before its 30 days.
    recent_earlier: Option<bool>,
    /// The user's own tags.
    my_tags: &'a [String],
    /// The user's target price in the current store region, which region names too.
    target_price_cents: Option<u32>,
    /// The day a finished game was finished (YYYY-MM-DD).
    finished_on: Option<String>,
    /// The place in the user's play queue, from 1.
    queue: Option<u32>,
}

impl<'a> Game<'a> {
    fn of(r: &'a GameRow) -> Self {
        let note = r.note.text.trim();
        Game {
            appid: r.appid,
            name: r.has_name().then_some(r.name.as_str()),
            score: r.score,
            tags: r.tags.iter().map(|t| t.name.as_str()).collect(),
            rating_percent: r.rating_percent(),
            review_count: r.review.as_ref().map(|v| v.total),
            updated_at: r.last_update,
            release_date: r.release_date.as_deref(),
            released_at: r.release_ts,
            playtime_minutes: r.playtime_min,
            recent_minutes: r.recent_min,
            last_played_at: r.last_played,
            achievements_unlocked: r.achievements.map(|a| a.unlocked),
            achievements_total: r.achievements.map(|a| a.total),
            status: r.note.status.map(|s| s.as_str()),
            my_rating: r.note.rating,
            note: (!note.is_empty()).then_some(note),
            price_cents: r.price.map(|p| p.final_cents),
            original_price_cents: r.price.map(|p| p.original_cents),
            discount_percent: r.price.map(|p| p.discount_pct),
            region: (r.price.map(|p| p.region))
                .or(r.target.map(|t| t.region))
                .map(Region::code),
            players: r.players,
            recent_earlier: r.recent_min.map(|_| r.recent_earlier),
            my_tags: &r.my_tags,
            target_price_cents: r.target.map(|t| t.cents),
            finished_on: r.note.finished_day().map(|d| d.to_string()),
            queue: r.queue,
        }
    }

    /// The same fields as in JSON, in the same order; tags joined with ";" (a name may have one too:
    /// JSON keeps the names apart). A new field goes last, for scripts that read the CSV by position.
    fn cells(&self) -> Vec<Cell> {
        vec![
            Cell::number(self.appid),
            Cell::opt_text(self.name),
            Cell::opt(self.score),
            Cell::text(self.tags.join(";")),
            Cell::opt(self.rating_percent),
            Cell::opt(self.review_count),
            Cell::opt(self.updated_at),
            Cell::opt_text(self.release_date),
            Cell::opt(self.released_at),
            Cell::number(self.playtime_minutes),
            Cell::opt(self.recent_minutes),
            Cell::opt(self.last_played_at),
            Cell::opt(self.achievements_unlocked),
            Cell::opt(self.achievements_total),
            Cell::opt_text(self.status),
            Cell::opt(self.my_rating),
            Cell::opt_text(self.note),
            Cell::opt(self.price_cents),
            Cell::opt(self.original_price_cents),
            Cell::opt(self.discount_percent),
            Cell::opt_text(self.region),
            Cell::opt(self.players),
            Cell::opt(self.recent_earlier),
            Cell::text(self.my_tags.join(";")),
            Cell::opt(self.target_price_cents),
            Cell::opt_text(self.finished_on.as_deref()),
            Cell::opt(self.queue),
        ]
    }
}

/// The CSV header: the field names of Game, in its order (a test holds them together).
const GAME_FIELDS: [&str; 27] = [
    "appid",
    "name",
    "score",
    "tags",
    "rating_percent",
    "review_count",
    "updated_at",
    "release_date",
    "released_at",
    "playtime_minutes",
    "recent_minutes",
    "last_played_at",
    "achievements_unlocked",
    "achievements_total",
    "status",
    "my_rating",
    "note",
    "price_cents",
    "original_price_cents",
    "discount_percent",
    "region",
    "players",
    "recent_earlier",
    "my_tags",
    "target_price_cents",
    "finished_on",
    "queue",
];

fn write_json(out: &mut dyn Write, value: &impl Serialize) -> Result<(), Failure> {
    // JSON writes control characters as escapes, so the text is written as it is.
    let text = serde_json::to_string_pretty(value).map_err(|e| Failure::Run(e.to_string()))?;
    let mut text = escape_json_controls(&text);
    text.push('\n');
    out.write_all(text.as_bytes())?;
    Ok(())
}

fn write_csv(out: &mut dyn Write, rows: &[&GameRow]) -> Result<(), Failure> {
    let header = GAME_FIELDS.map(Cell::text);
    let lines = std::iter::once(csv_line(&header))
        .chain(rows.iter().map(|r| csv_line(&Game::of(r).cells())));
    csv_out(out, lines)
}

/// CSV lines end with CRLF, as spreadsheets expect.
fn csv_out(out: &mut dyn Write, lines: impl Iterator<Item = String>) -> Result<(), Failure> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&line);
        text.push_str("\r\n");
    }
    out.write_all(text.as_bytes())?;
    Ok(())
}

#[derive(Serialize)]
struct ShowOut<'a> {
    schema: u32,
    game: Game<'a>,
    /// The store region of the price records.
    region: &'static str,
    prices: Vec<PriceOut>,
    /// The playtime of the last 12 months, by day, week or month.
    play: Vec<PlayOut>,
}

#[derive(Serialize)]
struct PriceOut {
    at: i64,
    price_cents: u64,
    original_price_cents: u64,
    discount_percent: u8,
}

impl From<&PricePoint> for PriceOut {
    fn from(p: &PricePoint) -> Self {
        PriceOut {
            at: p.at,
            price_cents: p.final_cents,
            original_price_cents: p.original_cents,
            discount_percent: p.discount_pct,
        }
    }
}

#[derive(Serialize)]
struct PlayOut {
    first: String,
    last: String,
    minutes: u32,
    /// Some of the time may be from before the period.
    earlier: bool,
}

impl From<Bar> for PlayOut {
    fn from(b: Bar) -> Self {
        PlayOut {
            first: b.first.to_string(),
            last: b.last.to_string(),
            minutes: b.gain.minutes,
            earlier: b.gain.earlier,
        }
    }
}

fn show(
    app: &mut App,
    o: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    // The playtime and the note would pass for none.
    fail_on(app.account_problem(), app, err)?;
    let appid = o.appid.unwrap_or_default();
    let Some(row) = app.game(appid) else {
        let failure = Failure::Run(t!("cli.game_not_found", appid = appid));
        return Err(with_problems(app, err, failure));
    };
    let notes = app.values_notes(&[&row]);
    warn(err, app.problems().into_iter().chain(notes));
    if o.json {
        let play = app.play_of(appid, Period::Year).map(|p| p.bars);
        let value = ShowOut {
            schema: SCHEMA,
            game: Game::of(&row),
            region: app.settings().region.code(),
            prices: app
                .price_records(appid)
                .iter()
                .map(PriceOut::from)
                .collect(),
            play: (play.unwrap_or_default().into_iter())
                .map(PlayOut::from)
                .collect(),
        };
        return write_json(out, &value);
    }
    if o.csv {
        return write_csv(out, &[&row]);
    }
    let details = (app.details(appid))
        .and_then(|d| serde_json::to_value(d).ok())
        .unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut fields: Vec<Vec<String>> = Vec::new();
    let mut field = |label: String, value: String| fields.push(vec![label, value]);
    let shown = details["fields"].as_array().into_iter().flatten();
    // Friends are other people, and an output may be kept.
    for f in shown.filter(|f| f["id"] != "friends") {
        field(text(&f["label"]), text(&f["value"]));
    }
    if let Some(target) = row.target {
        let price = format_cents(target.region, target.cents.into());
        field(t!("target.title"), price);
    }
    let tags: Vec<String> = row.tags.iter().map(|t| t.name.clone()).collect();
    let no_data = || t!("value.no_data");
    let or_none = |s: String| if s.is_empty() { no_data() } else { s };
    field(column_label("tags"), or_none(join(&tags)));
    let status = row.note.status.map(|s| s.label());
    field(
        column_label("status"),
        status.unwrap_or_else(|| t!("note.not_set")),
    );
    if let Some(day) = row.note.finished_day() {
        field(column_label("finished_on"), day.to_string());
    }
    let rating = row.note.rating.map(stars);
    field(
        column_label("my_rating"),
        rating.unwrap_or_else(|| t!("note.not_set")),
    );
    let my_tags = (!row.my_tags.is_empty()).then(|| join(&row.my_tags));
    field(
        column_label("my_tags"),
        my_tags.unwrap_or_else(|| t!("note.not_set")),
    );
    field(
        t!("note.text_label"),
        or_none(row.note.text.trim().to_owned()),
    );
    let title = format!("{} ({appid})", row.name);
    let mut lines = vec![title, String::new()];
    lines.extend(
        table(&[String::new(), String::new()], &fields, &[])
            .into_iter()
            .skip(1),
    );
    lines.extend([String::new(), t!("details.score")]);
    lines.extend(text(&details["score"]).lines().map(|l| format!("  {l}")));
    let history = &details["history"];
    lines.extend([String::new(), t!("game_history.play")]);
    lines.push(match history["play"]["total"].as_str() {
        Some(total) => format!("  {total}"),
        None => format!("  {}", t!("game_history.no_play")),
    });
    let points = history["price"]["points"].as_array().into_iter().flatten();
    let future = history["price"]["future"].as_array().into_iter().flatten();
    let prices: Vec<Vec<String>> = (points.chain(future))
        .map(|p| vec![text(&p["date"]), text(&p["price"]), text(&p["discount"])])
        .collect();
    if !prices.is_empty() {
        lines.extend([String::new(), t!("game_history.price_table")]);
        let empty = vec![String::new(); 3];
        let priced = table(&empty, &prices, &[false, true, true]);
        lines.extend(priced.into_iter().skip(1).map(|l| format!("  {l}")));
    }
    write_lines(out, &lines)
}

#[derive(Serialize)]
struct StatsOut {
    schema: u32,
    period: String,
    /// The day recording started (YYYY-MM-DD); null without records.
    since: Option<String>,
    total_minutes: u32,
    /// Some of the time may be from before the period.
    earlier: bool,
    games: Vec<StatsGame>,
    bars: Vec<PlayOut>,
    /// The games finished in the period, the latest first.
    finished: Vec<StatsFinished>,
    /// More about a calendar year; null for another period and for a year without records.
    year: Option<StatsYear>,
    /// The achievements unlocked in the period; null when those of no game are known.
    achievements: Option<StatsAchievements>,
}

#[derive(Serialize)]
struct StatsAchievements {
    unlocked: u32,
    /// How many unlocked achievements have no usable date. They are in no period.
    without_date: u32,
    /// The earliest date of all (YYYY-MM-DD), in the period or not; null without any.
    first_on: Option<String>,
    games: Vec<StatsUnlocked>,
    bars: Vec<UnlockedOut>,
}

impl StatsAchievements {
    fn new(app: &App, unlocks: Unlocks) -> Self {
        Self {
            unlocked: unlocks.games.iter().map(|game| game.1).sum(),
            without_date: unlocks.undated,
            first_on: unlocks.since.map(|day| day.to_string()),
            games: (unlocks.games.into_iter())
                .map(|(appid, unlocked)| StatsUnlocked {
                    appid,
                    name: app.game_name(appid),
                    unlocked,
                })
                .collect(),
            bars: (unlocks.bars.into_iter())
                .map(|b| UnlockedOut {
                    first: b.first.to_string(),
                    last: b.last.to_string(),
                    unlocked: b.count,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct StatsUnlocked {
    appid: u32,
    name: String,
    unlocked: u32,
}

#[derive(Serialize)]
struct UnlockedOut {
    first: String,
    last: String,
    unlocked: u32,
}

#[derive(Serialize)]
struct StatsYear {
    games_played: usize,
    /// Null when the records do not begin before the year.
    first_time: Option<usize>,
    /// Null when the year before was not recorded as a whole.
    year_before: Option<StatsTime>,
}

#[derive(Serialize)]
struct StatsTime {
    minutes: u32,
    earlier: bool,
}

impl From<YearPlay> for StatsYear {
    fn from(year: YearPlay) -> Self {
        let time = |Recent { minutes, earlier }| StatsTime { minutes, earlier };
        Self {
            games_played: year.played,
            first_time: year.first_time,
            year_before: year.before.map(time),
        }
    }
}

#[derive(Serialize)]
struct StatsFinished {
    appid: u32,
    name: String,
    /// YYYY-MM-DD.
    finished_on: String,
}

#[derive(Serialize)]
struct StatsGame {
    appid: u32,
    name: String,
    minutes: u32,
    earlier: bool,
}

fn stats(app: &App, o: &Options, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Failure> {
    let period = o.period.unwrap_or(Period::Days30);
    fail_on(
        app.account_problem().or_else(|| app.stats_problem()),
        app,
        err,
    )?;
    warn(err, app.problems().into_iter().chain(app.stats_notes()));
    if o.json || o.csv {
        let (stats, year, since) = match app.play_stats(period) {
            Some((s, year, since)) => (Some(s), year, since),
            None => (None, None, None),
        };
        let (bars, games) = stats.map_or_else(Default::default, |s| (s.bars, s.games));
        let games: Vec<StatsGame> = (games.into_iter())
            .map(|(appid, r)| StatsGame {
                appid,
                name: app.game_name(appid),
                minutes: r.minutes,
                earlier: r.earlier,
            })
            .collect();
        if o.csv {
            let header = ["appid", "name", "minutes", "earlier"].map(Cell::text);
            let rows = games.iter().map(|g| {
                csv_line(&[
                    Cell::number(g.appid),
                    Cell::text(g.name.clone()),
                    Cell::number(g.minutes),
                    Cell::number(g.earlier),
                ])
            });
            return csv_out(out, std::iter::once(csv_line(&header)).chain(rows));
        }
        let value = StatsOut {
            schema: SCHEMA,
            period: period_id(period),
            since: since.map(|d| d.to_string()),
            total_minutes: games.iter().map(|g| g.minutes).fold(0, u32::saturating_add),
            earlier: games.iter().any(|g| g.earlier),
            games,
            bars: bars.into_iter().map(PlayOut::from).collect(),
            finished: (app.finished(period).into_iter())
                .map(|g| StatsFinished {
                    appid: g.id,
                    name: g.name,
                    finished_on: g.date,
                })
                .collect(),
            year: year.map(StatsYear::from),
            achievements: app.unlocks(period).map(|u| StatsAchievements::new(app, u)),
        };
        return write_json(out, &value);
    }
    let shown = serde_json::to_value(app.stats(period)).unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let title = match period {
        Period::Days30 => t!("stats.title.days30"),
        Period::Days90 => t!("stats.title.days90"),
        Period::Year => t!("stats.title.year"),
        Period::All => t!("stats.title.all"),
        Period::Calendar(year) => t!("stats.title.calendar", year = year),
    };
    let mut lines = vec![title];
    match shown["since"].as_str() {
        Some(since) => {
            if shown["recorded"] == true {
                lines.push(t!("stats.total", time = text(&shown["total"])));
            }
            lines.extend(shown["facts"].as_array().into_iter().flatten().map(text));
            lines.push(t!("stats.since", date = since));
        }
        None => lines.push(t!("stats.none")),
    }
    let rows = |list: &Value, value: &str| -> Vec<Vec<String>> {
        (list.as_array().into_iter().flatten())
            .map(|g| vec![text(&g["name"]), text(&g[value])])
            .collect()
    };
    let games = rows(&shown["games"], "text");
    if !games.is_empty() {
        lines.extend([String::new(), t!("stats.top_games")]);
        let header = [column_label("name"), column_label("playtime")];
        lines.extend(table(&header, &games, &[false, true]));
    }
    let finished = rows(&shown["finished"], "date");
    if !finished.is_empty() {
        lines.extend([String::new(), t!("stats.finished", count = finished.len())]);
        let header = [column_label("name"), column_label("finished_on")];
        lines.extend(table(&header, &finished, &[]));
    }
    let achievements = &shown["achievements"];
    lines.extend([String::new(), t!("achievements.title")]);
    lines.push(text(&achievements["summary"]));
    lines.extend(
        achievements["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text),
    );
    let games = rows(&achievements["games"], "text");
    if !games.is_empty() {
        lines.extend([String::new(), t!("stats.achievements.top_games")]);
        let header = [column_label("name"), column_label("achievements")];
        lines.extend(table(&header, &games, &[false, true]));
    }
    write_lines(out, &lines)
}

fn export(app: &App, o: &Options, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Failure> {
    let path = out_path(o).unwrap_or_default();
    warn(err, app.problems());
    let done = app.export_backup(&path, None).map_err(Failure::Run)?;
    write_lines(out, &[done])
}

#[derive(Serialize)]
struct AccountsOut {
    schema: u32,
    accounts: Vec<AccountOut>,
}

#[derive(Serialize)]
struct AccountOut {
    account_id: u32,
    /// A string: it is larger than a JSON number keeps exactly in many readers.
    steamid64: String,
    name: String,
    /// The account the other commands show without --account.
    current: bool,
}

fn accounts(
    app: &App,
    o: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    fail_on(app.accounts_problem(), app, err)?;
    warn(err, app.problems());
    let current = app.account().map(|a| a.account_id);
    let all: Vec<AccountOut> = (app.accounts().iter())
        .map(|a| AccountOut {
            account_id: a.account_id,
            steamid64: a.steamid64.to_string(),
            name: a.persona_name.clone(),
            current: current == Some(a.account_id),
        })
        .collect();
    if o.json {
        let value = AccountsOut {
            schema: SCHEMA,
            accounts: all,
        };
        return write_json(out, &value);
    }
    if o.csv {
        let header = ["account_id", "steamid64", "name", "current"].map(Cell::text);
        let rows = all.iter().map(|a| {
            csv_line(&[
                Cell::number(a.account_id),
                Cell::number(&a.steamid64),
                Cell::text(a.name.clone()),
                Cell::number(a.current),
            ])
        });
        return csv_out(out, std::iter::once(csv_line(&header)).chain(rows));
    }
    if all.is_empty() {
        return write_lines(out, &[t!("toolbar.no_account")]);
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|a| {
            let mark = if a.current { "*" } else { "" };
            vec![mark.to_owned(), a.account_id.to_string(), a.name.clone()]
        })
        .collect();
    let header = [String::new(), "ID".to_owned(), column_label("name")];
    write_lines(out, &table(&header, &rows, &[false, true, false]))
}
