# Security

dblit handles database credentials and runs queries against databases you care about, so security
reports are taken seriously.

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting instead: on the
repository page, open **Security**, then **Report a vulnerability**.

Include what you found, how to reproduce it and the version you tested. You will get an answer
within a week.

## Scope

Especially relevant:

- any way to make dblit write to a connected database;
- credentials or API keys reaching disk, logs, crash reports or the interface layer;
- the interface layer reaching the network, the file system or the shell;
- update or download integrity.
