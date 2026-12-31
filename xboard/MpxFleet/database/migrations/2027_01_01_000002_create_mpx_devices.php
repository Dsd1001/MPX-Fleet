<?php

use Illuminate\Database\Migrations\Migration;
use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\Schema;

return new class extends Migration {
    public function up(): void
    {
        if (!Schema::hasTable('mpx_devices')) {
            Schema::create('mpx_devices', function (Blueprint $table) {
                $table->id();
                $table->unsignedBigInteger('user_id');
                $table->string('device', 64);
                $table->string('link', 16);
                $table->string('platform', 32);
                $table->string('version', 32);
                $table->unsignedBigInteger('created_at');
                $table->unsignedBigInteger('seen_at');
                $table->unique(['user_id', 'device']);
            });
        }
    }

    public function down(): void
    {
    }
};
