#!/bin/sh
# Runs the test panel in the foreground. Usage: serve.sh <xboard directory> <port>
cd "$1"; [ -f .mpx-test ] || { echo "not a test panel"; exit 1; }
cd public; PHP_CLI_SERVER_WORKERS=4 exec php -S "${HOST:-127.0.0.1}:$2" ../vendor/laravel/framework/src/Illuminate/Foundation/resources/server.php
