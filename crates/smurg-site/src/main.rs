//! `smurg-site build`: writes the site into `apps/site/dist` (see `smurg_site::build`).

use std::process::ExitCode;

use smurg_site::build::{Options, build};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args != ["build"] {
        eprintln!("usage: smurg-site build");
        return ExitCode::from(2);
    }
    let options = Options::of_this_checkout();
    match build(&options) {
        Ok(report) => {
            println!(
                "smurg-site: {} files in {}",
                report.files.len(),
                options.out.display()
            );
            ExitCode::SUCCESS
        }
        Err(problems) => {
            for problem in &problems {
                eprintln!("smurg-site: {problem}");
            }
            eprintln!("smurg-site: {} problem(s); nothing was written", problems.len());
            ExitCode::FAILURE
        }
    }
}
