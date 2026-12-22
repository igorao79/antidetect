#!/usr/bin/env bash
# Installs or updates an Owl server on a Debian or Ubuntu machine. Owl runs it
# over SSH as root (`workspace_deploy.rs`) after uploading the server's sources
# as a tar file. It prints `OWL_STEP <step>` as it goes and ends with
# `OWL_LINK <owner link>`, or `OWL_HAS_OWNER` when the server already has one.
#
# HTTPS comes from Caddy in a container on a machine whose ports 80 and 443
# are free, and from the nginx already there when nginx holds them: Owl adds
# a site of its own for the domain and certbot gets its certificate, leaving
# the machine's other sites alone. What the script installed is listed in
# /opt/owl-server/installed, so it can be taken off again.
#
#   workspace_deploy.sh <bundle.tar> <public url> <domain or ""> <server name>
set -euo pipefail
bundle="$1" public_url="$2" domain="$3" name="$4"
dir=/opt/owl-server
record="$dir/installed"
compose() { docker compose -f "$dir/donut-sync/docker-compose.yml" --project-name owl "$@"; }
remember() { grep -qxF "$1" "$record" 2> /dev/null || echo "$1" >> "$record"; }

# shellcheck disable=SC1091
. /etc/os-release
case " ${ID:-} ${ID_LIKE:-} " in
  *" debian "* | *" ubuntu "*) ;;
  *)
    echo "OWL_ERROR unsupported_os ${PRETTY_NAME:-${ID:-unknown}}"
    exit 3
    ;;
esac

# Who holds ports 80 and 443 decides how HTTPS is served, and is checked
# before anything is installed.
web=caddy
if [ -n "$domain" ]; then
  holders=$(ss -ltnpH '( sport = :80 or sport = :443 )' 2> /dev/null \
    | grep -o 'users:(("[^"]*"' | cut -d'"' -f2 | sort -u | tr '\n' ' ' || true)
  for holder in $holders; do
    case "$holder" in
      nginx) web=nginx ;;
      docker-proxy)
        # Caddy from an earlier install, or somebody else's container.
        if [ -z "$(compose --profile https ps -q caddy 2> /dev/null || true)" ]; then
          echo "OWL_ERROR ports_busy docker"
          exit 6
        fi
        ;;
      *)
        echo "OWL_ERROR ports_busy $holder"
        exit 6
        ;;
    esac
  done
fi
# Owl's nginx site takes IPv6 only where nginx already does. Otherwise its
# IPv6 listener (and the one certbot adds for 443) would be the only one, and
# so the default server for every IPv6 visitor of the machine's other sites.
listen6=""
if [ "$web" = nginx ] && ss -ltnH '( sport = :80 )' 2> /dev/null | awk '{print $4}' | grep -qx '\[::\]:80'; then
  listen6="    listen [::]:80;"
fi
mkdir -p "$dir"

echo "OWL_STEP docker"
export DEBIAN_FRONTEND=noninteractive
if ! command -v curl > /dev/null; then
  apt-get update -q
  apt-get install -y -q curl ca-certificates
fi
if ! command -v docker > /dev/null || ! docker compose version > /dev/null 2>&1; then
  remember docker
  # Docker's own packages first; a release too new for them gets the
  # distribution's.
  if ! curl -fsSL https://get.docker.com | sh; then
    apt-get update -q
    apt-get install -y -q docker.io
    apt-get install -y -q docker-compose-v2 || apt-get install -y -q docker-compose-plugin \
      || apt-get install -y -q docker-compose
  fi
fi
if ! docker compose version > /dev/null 2>&1; then
  echo "OWL_ERROR no_compose"
  exit 5
fi
systemctl enable --now docker > /dev/null 2>&1 || true

echo "OWL_STEP server"
tar -xf "$bundle" -C "$dir"
rm -f "$bundle"
# The settings Owl manages are rewritten; anything else in .env is kept.
env_file="$dir/donut-sync/.env"
kept=$(grep -vE '^(PUBLIC_URL|WORKSPACE_NAME|DOMAIN|OWL_PORT)=' "$env_file" 2> /dev/null || true)
# It may hold storage keys, so nobody else reads it even while it is written.
rm -f "$env_file.new"
(umask 077 && : > "$env_file.new")
{
  [ -n "$kept" ] && printf '%s\n' "$kept"
  echo "PUBLIC_URL=$public_url"
  echo "WORKSPACE_NAME=$name"
  if [ -n "$domain" ]; then
    echo "DOMAIN=$domain"
    # Behind Caddy or nginx the server answers only on this machine.
    echo "OWL_PORT=127.0.0.1:12342"
  fi
} > "$env_file.new"
mv "$env_file.new" "$env_file"

# nginx already answers on 80 and 443, so the firewall lets them through.
firewall=$(ufw status 2> /dev/null || true)
if [ "$web" = caddy ] && grep -q "Status: active" <<< "$firewall"; then
  if [ -n "$domain" ]; then
    ufw allow 80/tcp > /dev/null
    ufw allow 443/tcp > /dev/null
  else
    ufw allow 12342/tcp > /dev/null
  fi
fi

profile=()
[ -n "$domain" ] && [ "$web" = caddy ] && profile=(--profile https)
compose ${profile[@]+"${profile[@]}"} up -d --build --remove-orphans

healthy=""
for _ in $(seq 1 90); do
  if compose exec -T owl-server wget -qO- http://127.0.0.1:12342/health > /dev/null 2>&1; then
    healthy=1
    break
  fi
  sleep 2
done
if [ -z "$healthy" ]; then
  compose logs --tail 20 owl-server || true
  echo "OWL_ERROR server_unhealthy"
  exit 4
fi

if [ "$web" = nginx ]; then
  echo "OWL_STEP https"
  if [ -d /etc/nginx/sites-available ] && [ -d /etc/nginx/sites-enabled ]; then
    site=/etc/nginx/sites-available/owl-server.conf
    enabled=/etc/nginx/sites-enabled/owl-server.conf
  else
    site=/etc/nginx/conf.d/owl-server.conf
    enabled=""
  fi
  # A configuration nginx already refuses is not ours to repair or replace.
  if ! nginx -t > /dev/null 2>&1; then
    nginx -t 2>&1 | tail -n 3 || true
    echo "OWL_ERROR nginx_config"
    exit 7
  fi
  # Until the new site has its certificate, the one it replaces can come back.
  before="$site.before" written=""
  rm -f "$before"
  undo_site() {
    if [ -z "$written" ]; then
      return
    elif [ -f "$before" ]; then
      mv "$before" "$site"
    else
      rm -f "$site" ${enabled:+"$enabled"}
    fi
    ! nginx -t > /dev/null 2>&1 || systemctl reload nginx || true
  }
  # Written once for a domain: certbot adds its HTTPS lines to it, and an
  # update keeps them.
  if ! grep -qE "server_name[^;]*[[:space:]]${domain//./\\.}[;[:space:]]" "$site" 2> /dev/null; then
    [ ! -f "$site" ] || cp -p "$site" "$before"
    written=1
    cat > "$site" << EOF
# Owl server, added by Owl (workspace_deploy.sh). Remove it with the server.
server {
    listen 80;
$listen6
    server_name $domain;

    # Profile files of any size; the event stream stays open for hours.
    client_max_body_size 0;
    location / {
        proxy_pass http://127.0.0.1:12342;
        proxy_http_version 1.1;
        proxy_set_header Host \$host;
        proxy_set_header X-Forwarded-For \$proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto \$scheme;
        proxy_buffering off;
        proxy_request_buffering off;
        proxy_read_timeout 1h;
        proxy_send_timeout 1h;
    }
}
EOF
  fi
  [ -z "$enabled" ] || ln -sf "$site" "$enabled"
  remember "nginx-site $site"
  [ -z "$enabled" ] || remember "nginx-site $enabled"
  # Never leave nginx with a configuration it refuses: the other sites on
  # this machine keep running whatever happens here.
  if ! nginx -t > /dev/null 2>&1; then
    nginx -t 2>&1 | tail -n 3 || true
    undo_site
    echo "OWL_ERROR nginx_config"
    exit 7
  fi
  systemctl reload nginx
  if ! command -v certbot > /dev/null; then
    remember certbot
    apt-get update -q
    apt-get install -y -q certbot python3-certbot-nginx
  elif ! certbot plugins 2> /dev/null | grep -q nginx; then
    remember certbot-nginx
    apt-get install -y -q python3-certbot-nginx
  fi
  if ! certbot --nginx -d "$domain" --non-interactive --agree-tos \
    --register-unsafely-without-email --redirect --keep-until-expiring; then
    undo_site
    echo "OWL_ERROR certificate"
    exit 8
  fi
  rm -f "$before"
  remember "certificate $domain"
fi

echo "OWL_STEP owner"
out=$(compose exec -T owl-server node dist/cli owner-link 2>&1 || true)
link=$(printf '%s\n' "$out" | grep -o 'owl://join[^[:space:]]*' | head -n 1 || true)
if [ -n "$link" ]; then
  echo "OWL_LINK $link"
else
  echo "OWL_HAS_OWNER"
fi
