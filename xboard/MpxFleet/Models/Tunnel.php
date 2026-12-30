<?php

namespace Plugin\MpxFleet\Models;

use Illuminate\Database\Eloquent\Model;

class Tunnel extends Model
{
    protected $table = 'mpx_tunnels';
    protected $guarded = ['id'];
    protected $casts = [
        'enabled' => 'boolean',
        'port' => 'integer',
        'draft' => 'array',
        'group_ids' => 'array',
    ];

    public function open(?int $group): bool
    {
        return $this->enabled && (empty($this->group_ids) || in_array($group, $this->group_ids, true));
    }

    /** The first 16 digits of the token are the name of the exit, the rest its secret. */
    public function exitSecret(): string
    {
        return substr($this->exit_token, 16);
    }
}
