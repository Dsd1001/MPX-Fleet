#!/bin/sh
# Makes a throw-away test panel out of an Xboard checkout, with SQLite.
# Usage: [REDIS_PORT=n] setup.sh <xboard directory> <address it is reached at>
# Without a Redis port the cache is kept in files.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd); cd "$1"
[ -f artisan ] && [ ! -e .env -o -e .mpx-test ] || { echo "not a fresh checkout or a test panel: $1"; exit 1; }
touch .mpx-test
cat > .env <<E
APP_NAME=Xboard
APP_ENV=local
APP_KEY=base64:$(head -c 32 /dev/urandom | base64)
APP_DEBUG=false
APP_URL=$2
LOG_CHANNEL=single
DB_CONNECTION=sqlite
DB_DATABASE=test.sqlite
CACHE_DRIVER=redis
REDIS_HOST=127.0.0.1
REDIS_PORT=${REDIS_PORT:-1}
QUEUE_CONNECTION=sync
SESSION_DRIVER=array
BROADCAST_DRIVER=log
MAIL_DRIVER=log
INSTALLED=true
E
git checkout -q config/cache.php
if [ -n "${REDIS_PORT:-}" ]; then redis-cli -p "$REDIS_PORT" flushall > /dev/null
else sed -i.bak "s/'driver' => 'redis'/'driver' => 'file', 'path' => storage_path('framework\/cache\/data')/" config/cache.php; rm -f config/cache.php.bak; fi
rm -f test.sqlite* database/test.sqlite bootstrap/cache/config.php; : > test.sqlite; : > storage/logs/laravel.log
rm -rf plugins/MpxFleet storage/framework/cache/data; mkdir -p storage/framework/cache/data storage/framework/views
cp -R "$here/MpxFleet" plugins/
php artisan migrate --force > storage/logs/migrate.log 2>&1 || { tail -30 storage/logs/migrate.log; exit 1; }
php "$here/test/seed.php" "$PWD" "$2"
