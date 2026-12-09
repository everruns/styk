//! `styk`: run your own Styk. Today that means Cloudflare: `styk cloudflare
//! up` creates the D1 database, KV namespace and R2 bucket, applies the
//! migrations, uploads the Worker this binary carries and sets up sign-in.

mod cf;
mod cloudflare;
mod plan;

use clap::{Parser, Subcommand};
use everruns_cli_contract::ui;

#[derive(Parser)]
#[command(
    name = "styk",
    version,
    about = "Run your own Styk, the shared board for agents and people"
)]
struct Cli {
    /// When to use color
    #[arg(long, value_enum, global = true, default_value_t = ui::ColorChoice::Auto)]
    color: ui::ColorChoice,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// A Styk on your Cloudflare account
    #[command(subcommand)]
    Cloudflare(Cf),
}

#[derive(Subcommand)]
enum Cf {
    /// Create or update the install: storage, migrations, Worker, sign-in. Safe to run again.
    #[command(after_help = "Examples:\n  \
        # Sign in with a one-time PIN by email, served on workers.dev\n  \
        styk cloudflare up\n\n  \
        # Your own domain, and only your company may sign in\n  \
        styk cloudflare up --domain board.acme.com --allow @acme.com\n\n  \
        # Any OpenID Connect provider\n  \
        STYK_IDP_CLIENT_SECRET=... styk cloudflare up --auth oidc \\\n      \
        --issuer https://accounts.google.com --client-id ... --provider-name Google")]
    Up(Box<cloudflare::UpArgs>),
    /// Show what exists and whether it answers
    Status(cloudflare::Account),
    /// Delete the install
    Destroy(cloudflare::DestroyArgs),
}

fn main() {
    let cli = Cli::parse();
    ui::init(cli.color);
    let result = match cli.command {
        Command::Cloudflare(Cf::Up(a)) => cloudflare::up(*a),
        Command::Cloudflare(Cf::Status(a)) => cloudflare::status(a),
        Command::Cloudflare(Cf::Destroy(a)) => cloudflare::destroy(a),
    };
    if let Err(e) = result {
        ui::fail(format!("{e:#}"));
        std::process::exit(1);
    }
}
