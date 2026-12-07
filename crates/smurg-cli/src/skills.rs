//! `smurg skills get <name> [--reference <file>]`: the guides built into this executable, so the guide
//! always matches the commands of the binary that runs them.

use crate::client::CliError;
use smurg_proto::ErrorCode;

struct Guide {
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    references: &'static [(&'static str, &'static str)],
}

const GUIDES: &[Guide] = &[Guide {
    name: "smurg",
    summary: "Message other agents (yours and your teammates'), ask them questions and give them tasks.",
    text: include_str!("../skill/guide.md"),
    references: &[
        ("setup", include_str!("../skill/references/setup.md")),
        ("tasks", include_str!("../skill/references/tasks.md")),
        ("trust", include_str!("../skill/references/trust.md")),
        ("errors", include_str!("../skill/references/errors.md")),
    ],
}];

pub enum Request {
    Get { name: String, reference: Option<String> },
    List,
}

fn normalize(r: &str) -> &str {
    let r = r.strip_prefix("references/").unwrap_or(r);
    r.strip_suffix(".md").unwrap_or(r)
}

pub fn run(req: Request, json: bool) -> Result<(), CliError> {
    match req {
        Request::List => {
            for g in GUIDES {
                if json {
                    say!("{}", serde_json::json!({"name": g.name, "summary": g.summary}));
                } else {
                    say!("{}: {}", g.name, g.summary);
                }
            }
            Ok(())
        }
        Request::Get { name, reference } => {
            let g = GUIDES.iter().find(|g| g.name == name).ok_or_else(|| {
                CliError::new(
                    ErrorCode::NotFound,
                    format!("no guide {name:?}; `smurg skills list` lists them"),
                )
            })?;
            let text = match &reference {
                None => g.text,
                Some(r) => {
                    let want = normalize(r);
                    g.references
                        .iter()
                        .find(|(n, _)| *n == want)
                        .map(|(_, t)| *t)
                        .ok_or_else(|| {
                            let names: Vec<String> = g
                                .references
                                .iter()
                                .map(|(n, _)| format!("references/{n}.md"))
                                .collect();
                            CliError::new(
                                ErrorCode::NotFound,
                                format!("no reference {r:?}; there are: {}", names.join(", ")),
                            )
                        })?
                }
            };
            if json {
                say!(
                    "{}",
                    serde_json::json!({"name": g.name, "reference": reference, "markdown": text})
                );
            } else {
                if let Err(e) = crate::out::write_all(text) {
                    crate::out::end(&e);
                }
            }
            Ok(())
        }
    }
}
