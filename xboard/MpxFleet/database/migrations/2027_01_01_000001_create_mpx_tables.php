<?php

use Illuminate\Database\Migrations\Migration;
use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Schema;

return new class extends Migration {
    public function up(): void
    {
        $this->create('mpx_tunnels', function (Blueprint $table) {
            $table->id();
            $table->string('name');
            $table->boolean('enabled')->default(true);
            $table->unsignedInteger('port')->default(0);
            $table->string('scheduler_mode', 16)->default('auto');
            $table->text('group_ids')->nullable();
            $table->string('uid', 32)->unique();
            $table->string('exit_token', 64)->unique();
            $table->text('draft')->nullable();
            $table->timestamps();
        });
        $this->create('mpx_relays', function (Blueprint $table) {
            $table->id();
            $table->string('name');
            $table->boolean('enabled')->default(true);
            $table->string('host')->default('');
            $table->integer('port')->default(0);
            $table->double('download_mbps')->default(0);
            $table->double('upload_mbps')->default(0);
            $table->unsignedBigInteger('tunnel_id')->nullable();
            $table->timestamps();
        });
        $this->create('mpx_landings', function (Blueprint $table) {
            $table->id();
            $table->string('name');
            $table->boolean('enabled')->default(true);
            $table->string('address');
            $table->unsignedInteger('listen_port');
            $table->unsignedBigInteger('server_id')->nullable();
            $table->unsignedBigInteger('tunnel_id')->nullable();
            $table->text('draft')->nullable();
            $table->timestamps();
        });
        $this->create('mpx_users', function (Blueprint $table) {
            $table->unsignedBigInteger('user_id')->primary();
            $table->unsignedInteger('key_rotation')->default(0);
            $table->unsignedInteger('link_rotation')->default(0);
            $table->unsignedInteger('devices')->default(0);
        });
        $this->create('mpx_devices', function (Blueprint $table) {
            $table->id();
            $table->string('token', 64)->unique();
            $table->unsignedBigInteger('user_id');
            $table->string('device', 64)->nullable(); // null: a session of a web page
            $table->string('name', 64)->default('');
            $table->string('platform', 16)->default('other');
            $table->string('version', 32)->default('');
            $table->unsignedBigInteger('last_seen');
            $table->unique(['user_id', 'device']);
        });
        $this->create('mpx_options', function (Blueprint $table) {
            $table->string('name', 32)->primary();
            $table->string('value');
        });
        DB::table('mpx_options')->insertOrIgnore(['name' => 'master', 'value' => bin2hex(random_bytes(32))]);
    }

    private function create(string $name, Closure $columns): void
    {
        if (!Schema::hasTable($name)) {
            Schema::create($name, $columns);
        }
    }

    // Removing the plugin keeps the tables. They hold the secret every link and
    // key is made from, and installing it again should not lock everyone out.
    public function down(): void
    {
    }
};
