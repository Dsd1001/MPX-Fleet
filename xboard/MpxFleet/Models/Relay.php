<?php

namespace Plugin\MpxFleet\Models;

use Illuminate\Database\Eloquent\Model;

class Relay extends Model
{
    protected $table = 'mpx_relays';
    protected $guarded = ['id'];
    protected $casts = [
        'enabled' => 'boolean',
        'port' => 'integer',
        'download_mbps' => 'float',
        'upload_mbps' => 'float',
        'tunnel_id' => 'integer',
    ];
}
