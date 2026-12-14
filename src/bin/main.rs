#[cfg(feature = "jemalloc")]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use clap::{Parser, ValueEnum};
use std::process::ExitCode;
#[cfg(feature = "daemon")]
use validator::daemon;
use validator::{Severity, custom_rules, validate};

#[derive(Debug, ValueEnum, PartialEq, Eq, Clone, Copy)]
enum OutputFormat {
    Json,
    Yaml,
    PrettyJson,
}

impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.to_possible_value()
            .expect("no values are skipped")
            .get_name()
            .fmt(f)
    }
}

#[derive(Parser, Debug)]
#[command(name = "gtfs-validator", about = "Validates the gtfs file.")]
struct Opt {
    #[arg(
        short,
        long = "input",
        help = "Path to the gtfs file (can be a directory or a zip file) or HTTP URL of the file (will be downloaded)"
    )]
    input: Option<String>,
    /// Exit with status 1 for fatal issues or errors.
    #[arg(long, requires = "input", conflicts_with = "fail_on_warnings")]
    fail_on_errors: bool,
    /// Exit with status 1 for fatal issues, errors or warnings.
    #[arg(long, requires = "input")]
    fail_on_warnings: bool,
    #[arg(
        short,
        long = "max-issues",
        help = "The maximum number of issues per type",
        default_value = "1000"
    )]
    max_size: usize,
    #[arg(
        short,
        long = "output-format",
        help = "Output format (when using the validator in command line)",
        default_value_t = OutputFormat::Json,
        value_enum
    )]
    format: OutputFormat,
    #[arg(
        short,
        long = "custom-rules",
        help = "Provide a YAML file to customize some validation rules"
    )]
    custom_rules: Option<String>,
}

fn main() -> Result<ExitCode, anyhow::Error> {
    #[cfg(feature = "daemon")]
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    log::info!(
        "Allocator: {}",
        if cfg!(feature = "jemalloc") {
            "jemalloc"
        } else {
            "system"
        }
    );

    let opt = Opt::parse();
    let custom_rules = custom_rules::custom_rules(opt.custom_rules);

    if let Some(input) = opt.input {
        // The limit only affects the report. Check every issue before truncating.
        let check_status = opt.fail_on_errors || opt.fail_on_warnings;
        let limit = if check_status {
            usize::MAX
        } else {
            opt.max_size
        };
        let mut report = validate::generate_validation(&input, limit, &custom_rules);
        let mut failed = false;
        if check_status {
            for issues in report.validations.values_mut() {
                failed |= issues.iter().any(|issue| match issue.severity {
                    Severity::Fatal | Severity::Error => true,
                    Severity::Warning => opt.fail_on_warnings,
                    Severity::Information => false,
                });
                // An unreadable archive has no metadata and always reports its fatal issue.
                if report.metadata.is_some() {
                    issues.truncate(opt.max_size);
                }
            }
        }
        let validations = &report;
        let serialized = match opt.format {
            OutputFormat::Yaml => serde_norway::to_string(validations)?,
            OutputFormat::Json => serde_json::to_string(validations)?,
            OutputFormat::PrettyJson => serde_json::to_string_pretty(validations)?,
        };
        println!("{}", serialized);
        if failed {
            return Ok(ExitCode::FAILURE);
        }
    } else {
        #[cfg(feature = "daemon")]
        {
            log::info!("Starting the validator as a dæmon");
            daemon::run_server()?;
        }
        #[cfg(not(feature = "daemon"))]
        {
            eprintln!("transport-validator was compiled without support for running as daemon.");
            eprintln!("use -i to supply a local file to test instead.");
            return Ok(ExitCode::FAILURE);
        }
    }
    Ok(ExitCode::SUCCESS)
}
