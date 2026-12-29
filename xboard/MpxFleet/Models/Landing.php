<?php

namespace Plugin\MpxFleet\Models;

use App\Models\Server;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\BelongsTo;

class Landing extends Model
{
    protected $table = 'mpx_landings';
    protected $guarded = ['id'];
    protected $casts = ['enabled' => 'boolean', 'listen_port' => 'integer', 'server_id' => 'integer', 'tunnel_id' => 'integer', 'draft' => 'array'];

    public function server(): BelongsTo
    {
        return $this->belongsTo(Server::class, 'server_id');
    }

    /** Whoever may use its node may use it. */
    public function open(?int $group): bool
    {
        return $group !== null && in_array((string) $group, array_map('strval', $this->server?->group_ids ?? []), true);
    }

    /** The name the exit knows it by. */
    public function route(): string
    {
        return 'l' . $this->id;
    }
}
