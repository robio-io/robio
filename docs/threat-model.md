# Private room threat model

Scope covers a trusted game on a dedicated host, invited players, a local operator, a release maintainer and a backup custodian. Treat the network, client input, uploaded public assets and user-provided paths as potentially hostile. The operator, game rules and host OS can see authoritative state. This is an internal review outline. Independent review and deployment testing remain open.

| Boundary and failure | Existing check or mitigation | Operator responsibility and remaining exposure |
| --- | --- | --- |
| Browser to seat, copied link or leaked profile | TLS, checked contract, rotating resume tickets and confirmation | Share links privately. Prefer a fixed roster for named players. A shared code lets one person create many profiles. Reissue only after verifying the intended owner because the replacement inherits private state |
| Player to game, forged action or retry | Runtime validates framing, optional layouts and sequence numbers | Bind actions to the acting seat. Validate phase, inventory, ownership and current revision inside the rules. A fresh transport sequence can repeat an economic action |
| Game to player, hidden information leak | Separate views before encoding, explicit public files | Test every seat after reconnect, late join and rematch. Audit browser code, logs and timing side channels. Never place secrets in client assets |
| Internet to host, resource exhaustion | Bounded queues, handshakes and optional worker deadlines | Set whole-service budgets, ingress limits and disk alarms. Measure shared-IP effects. Test congestion and distributed load separately |
| Worker to host, untrusted code | Optional OS isolation and restricted descriptors | Review dependencies, deny unnecessary network and file access, and use a separate service user. A process boundary alone is insufficient for untrusted tenants |
| Local operator to room, excessive privilege | Private operator file and local control socket | Access permits destructive room operations. Restrict shell access and operator backups. Export fixed alert codes only. Keep a separate audit trail of grants, revocations and restores |
| Backup to live room, rollback or fork | Encrypted archive, trusted backup ID and deterministic replay | Escrow keys separately. Check freshness and later access changes. Fence the old writer. A valid old archive can revive revoked credentials |
| Build to deployment, substituted artifact | Signed game receipts, developer and release pins, npm checksums | Verify pins independently. Inspect native code and licenses. Protect the release tag and publisher. A valid signature does not establish safe behavior |

Before accepting untrusted workloads, independently review sandbox escape assumptions, operator privileges, recovery and abuse controls. Exercise containment, key rotation, stale backups and loss of identity in an isolated environment. Confirm a monitored private reporting channel with the repository owner before public release. Keep credentials, raw journals and private player data out of public issues.
