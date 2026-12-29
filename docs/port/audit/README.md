# Historical behavior evidence

These JSON records describe the FioriVoce C++ implementation of the [original behavior maps](../README.md#behavior-maps). Use the feature IDs to locate scenarios and the reasons for [deliberate differences](../differences.md). For Rust, [compare with the current Python checkout](../../PARITY.md#start-a-comparison).

Each record identifies an area and package. The `features` and `checklist` objects map behavior IDs to results from that project. A `verified` or `fixed` entry cites C++ files under `cpp` and `tests`. A `difference` links to a rationale. The other statuses describe work omitted, assigned elsewhere or specific to another platform.

The original `feature_audit.py` checks those C++ paths. Running it in a Rust checkout can report missing files even when Rust implements the behavior. It also cannot find features introduced after the maps were written. See the [Rust test guide](../../../tools/parity/README.md) for current checks.
