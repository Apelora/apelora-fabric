/**
 * How Prometheus and Alertmanager get their configuration: from the module's cables and settings,
 * written at every start (`script` of their runtimes). Written as YAML in its flow form, because
 * an instance's variables hold no line breaks.
 */

/** Sets `name` and `at` (address and port) for the cable `$u`, or goes on to the next cable. */
const EACH = 'v=${u%%:*}; at=$(printenv "$v") || continue; case $at in *:*) at="[$at]" ;; esac; at="$at:${u##*:}"; name=$(echo "${v#APELORA_SERVICE_}" | tr "A-Z_" "a-z-");';

export const PROMETHEUS_START = [
  "set -e;",
  `jobs=; for u in $PROMETHEUS_TARGETS; do ${EACH}`,
  'jobs="$jobs, {job_name: \\"$name\\", static_configs: [{targets: [\\"$at\\"]}]}"; done;',
  `alerts=; for u in $PROMETHEUS_ALERTMANAGERS; do ${EACH}`,
  'alerts="$alerts\\"$at\\", "; done;',
  "every=${PROMETHEUS_INTERVAL:-15}s;",
  // The one alert every design can use without writing rules. Many programs serve metrics only when told to, so it names both causes.
  `echo '{groups: [{name: modules, rules: [{alert: MetricsNotAnswering, expr: up == 0, for: 1m, labels: {severity: critical}, annotations: {summary: "{{ $labels.job }} serves no metrics: it is down, or its metrics are off"}}]}]}' > /etc/prometheus/modules.rules.yml;`,
  'echo "{global: {scrape_interval: $every, scrape_timeout: $([ ${PROMETHEUS_INTERVAL:-15} -lt 10 ] && echo $every || echo 10s), evaluation_interval: $every}, rule_files: [/etc/prometheus/modules.rules.yml],',
  'alerting: {alertmanagers: [{static_configs: [{targets: [$alerts]}]}]},',
  'scrape_configs: [{job_name: self, static_configs: [{targets: [\\"localhost:9090\\"]}]}$jobs]}" > /etc/prometheus/prometheus.yml;',
  "exec /bin/prometheus --config.file=/etc/prometheus/prometheus.yml --storage.tsdb.path=/prometheus --storage.tsdb.retention.time=${PROMETHEUS_RETENTION:-15}d",
].join(" ");

export const ALERTMANAGER_START = [
  "set -e;",
  `hooks=; for u in $ALERTMANAGER_NOTIFY; do ${EACH}`,
  'hooks="$hooks{url: \\"http://$at/\\", send_resolved: true}, "; done;',
  '[ -n "$hooks" ] || echo "Nothing is cabled to notify: alerts are shown here and sent nowhere." >&2;',
  'echo "{route: {receiver: cabled, group_by: [alertname, job], group_wait: ${ALERTMANAGER_WAIT:-30}s, repeat_interval: ${ALERTMANAGER_REPEAT:-4}h}, receivers: [{name: cabled, webhook_configs: [$hooks]}]}" > /etc/alertmanager/alertmanager.yml;',
  "exec /bin/alertmanager --config.file=/etc/alertmanager/alertmanager.yml --storage.path=/alertmanager --cluster.listen-address=",
].join(" ");
