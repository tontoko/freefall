//! Entry point for `freefall-linux-app` (GTK4 desktop app).
//!
//! Supports `--fake` (offline/fake backends for testing) and `--onboarding` (open onboarding immediately).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fake = args.iter().any(|a| a == "--fake");
    let force_onboarding = args.iter().any(|a| a == "--onboarding");
    let self_test = args.iter().any(|a| a == "--self-test");
    std::process::exit(freefall_linux::gui::run(fake, force_onboarding, self_test));
}
