mod peer_pid;

fn main() -> std::process::ExitCode {
    combine_cli::cli::main(peer_pid::peer_pid, peer_pid::program_of)
}
