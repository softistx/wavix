# wavix-proto

The wire types Wavix's Rust crates share: the negotiated moq-lite wire
identifier, the 8-byte header in front of every Opus object (a 32-bit sequence
and a 48 kHz timestamp) and the JSON `events` track messages. A test pins the
wire identifier to the one `moq-net` negotiates, so a dependency bump that
changes it fails loudly. The TypeScript client mirrors these types and reads the
same JSON fixtures under `fixtures/`.
