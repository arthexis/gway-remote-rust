# Consumer template consumer-v1

This is a static starter. No deployment runtime is included. From the project
root run `ansibler check ansible/ --json`. A clean structural report by
itself never proves deployment safety.

Edit release.yml to identify the candidate, authority profile, logical path
references, services, timers, stores, migrations and stable entrypoints.
Keep node data and credentials outside this tree. Each hook imports its own
tasks/main.yml. Start with observation in pre_cut and post_cut. Restrict
mutations to cut. No service, backup or health check is implicit.

Use `ansibler init --template consumer-v1 --provider remote_rust --check`
to compare with the seed. Custom edits count as conflicts and are preserved.
Review upgrades in a fresh directory. Do not replace an existing launcher.
The root deploy.sh requires a trusted canonical ANSIBLER_BIN pinned to
Ansibler 0.8.0. Only disposable --lab rehearsals are supported. Never point this starter at live services.
