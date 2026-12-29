/**
 * Writes NGINX's configuration from the module's cables and settings, then starts it (`script` of
 * its runtime). A module without a service address is found by its name, looked up again every ten
 * seconds, so NGINX keeps working when that module gets another address. One line in the end: an
 * instance's variables hold no line breaks.
 */
export const NGINX_START = [
  "set -e;",
  // The resolver and the search domain: NGINX does its own lookups and knows no search domain.
  'ns=; dom=; while read -r k v rest; do case $k in nameserver) [ -n "$ns" ] || ns=$v ;; search|domain) dom=$v ;; esac; done < /etc/resolv.conf;',
  'case $ns in *:*) ns="[$ns]" ;; esac;',
  "servers=; n=; for u in $NGINX_UPSTREAMS; do",
  'host=$(printenv "${u%%:*}") || continue; port=${u##*:}; n=x$n;',
  "case $host in",
  '*:*) servers="$servers server [$host]:$port;" ;;',
  '*[!0-9.]*) case $host in *.*) ;; *) host="$host${dom:+.$dom}" ;; esac; servers="$servers server $host:$port resolve;" ;;',
  '*) servers="$servers server $host:$port;" ;;',
  "esac; done;",
  // The only module behind it is never set aside: its name can have an IPv4 and an IPv6 address, and
  // after one failure on each NGINX would answer 502 for ten seconds without asking again.
  '[ "$n" != x ] || servers="${servers%;} max_fails=0;";',
  'listen=; for p in ${NGINX_LISTEN:-80}; do listen="$listen listen $p; listen [::]:$p;"; done;',
  'case $NGINX_BALANCING in least-conn) lb="least_conn;" ;; ip-hash) lb="ip_hash;" ;; *) lb= ;; esac;',
  // Typed by a person: anything that is not part of a host name would be read as configuration.
  'name=${NGINX_SERVER_NAME:-_}; case $name in *[!A-Za-z0-9.*_\\ -]*) echo "The server name has characters no host name has; answering for every name." >&2; name=_ ;; esac;',
  'zone=; rate=; if [ "${NGINX_RATE_LIMIT:-0}" -gt 0 ]; then',
  'zone="limit_req_zone \\$binary_remote_addr zone=clients:10m rate=${NGINX_RATE_LIMIT}r/s; limit_req_status 429;";',
  'rate="limit_req zone=clients burst=$NGINX_RATE_LIMIT nodelay;"; fi;',
  'if [ -n "$servers" ]; then',
  // An idle connection is closed before the module closes it (Gunicorn after 2 seconds, Node and Apache
  // after 5): a request sent at that moment is lost. Under load, connections are still reused.
  'up="upstream cabled { zone cabled 64k; $lb $servers keepalive 32; keepalive_timeout 1s; }";',
  // A module whose server lost its power refuses nothing: after three seconds the next one is asked.
  'loc="proxy_pass http://cabled; proxy_http_version 1.1; proxy_connect_timeout 3s; proxy_set_header Host \\$http_host;',
  "proxy_set_header X-Real-IP \\$remote_addr; proxy_set_header X-Forwarded-For \\$proxy_add_x_forwarded_for;",
  'proxy_set_header X-Forwarded-Proto \\$scheme; proxy_set_header Upgrade \\$http_upgrade; proxy_set_header Connection \\$connection_upgrade;";',
  'else up=; loc="root /usr/share/nginx/html; index index.html;"; fi;',
  'echo "user nginx; worker_processes ${NGINX_WORKERS:-auto}; error_log /dev/stderr notice; pid /run/nginx.pid;',
  "events { worker_connections ${NGINX_CONNECTIONS:-1024}; }",
  "http { include /etc/nginx/mime.types; default_type application/octet-stream; access_log /dev/stdout; sendfile on; server_tokens off;",
  "gzip ${NGINX_GZIP:-on}; client_max_body_size ${NGINX_MAX_BODY:-1}m; ${ns:+resolver $ns valid=10s;}",
  "map \\$http_upgrade \\$connection_upgrade { default upgrade; '' ''; } $zone $up",
  'server { $listen server_name $name; location / { $rate $loc } } }" > /etc/nginx/nginx.conf;',
  "nginx -t; exec nginx -g 'daemon off;'",
].join(" ");
