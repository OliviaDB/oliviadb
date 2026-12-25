# Agent Check: OliviaDB

## Overview

[OliviaDB][1] is a database server for hierarchical data. This check reads the server's
`/metrics` endpoint and collects requests and errors, latency, transactions and retries, write
stalls, storage and compaction, disk space, backups and certificate expiry. It comes with one
dashboard and monitors with a runbook link each.

## Setup

### Installation

The check is not part of the Agent package. Build a wheel from this directory and install it with
the Agent's `integration install -w <wheel>` command, as described in [Use community
integrations][2]. Without the check, the Agent's generic [OpenMetrics integration][3] gives the
same metric names when `namespace` is `oliviadb` and `raw_metric_prefix` is `oliviadb_`; the
dashboard and the monitors work with it too, except the service check monitor, whose check name
is the same.

### Configuration

1. Make an API key with the `admin` profile for the Agent and put it in a file only the Agent can
   read.
2. Edit `oliviadb.d/conf.yaml` in the Agent's configuration directory:

   ```yaml
   init_config:

   instances:
     - openmetrics_endpoint: https://oliviadb.example.com:8443/metrics
       tls_ca_cert: /etc/datadog-agent/certs/oliviadb-ca.pem
       auth_token:
         reader:
           type: file
           path: /etc/datadog-agent/secrets/oliviadb-admin-key
         writer:
           type: header
           name: Authorization
           value: Bearer <TOKEN>
   ```

3. [Restart the Agent][4].

### Validation

Run the Agent's [status command][5] and look for `oliviadb` under the Checks section.

## Data Collected

### Metrics

See [metadata.csv][6]. A series appears once the server has something to report: backup metrics
after a server-run backup, certificate metrics with TLS, archive metrics with the continuous
archive.

### Service Checks

See [service_checks.json][7].

### Events

The integration sends no events.

## Uninstallation

Remove `oliviadb.d/conf.yaml`, remove the check with `datadog-agent integration remove
datadog-oliviadb`, and restart the Agent.

## Support

Open an issue at [OliviaDB/oliviadb][8], or write to datadog@olivia-db.com.

[1]: https://olivia-db.com
[2]: https://docs.datadoghq.com/agent/guide/use-community-integrations/
[3]: https://docs.datadoghq.com/integrations/openmetrics/
[4]: https://docs.datadoghq.com/agent/guide/agent-commands/#start-stop-and-restart-the-agent
[5]: https://docs.datadoghq.com/agent/guide/agent-commands/#agent-status-and-information
[6]: https://github.com/DataDog/integrations-extras/blob/master/oliviadb/metadata.csv
[7]: https://github.com/DataDog/integrations-extras/blob/master/oliviadb/assets/service_checks.json
[8]: https://github.com/OliviaDB/oliviadb/issues
