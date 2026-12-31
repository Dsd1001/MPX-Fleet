<?php
// Fills the test panel: an admin, two groups, three users and three nodes.
[, $root, $url] = $argv;
require "$root/vendor/autoload.php";
$app = require "$root/bootstrap/app.php";
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();

use App\Models\{Plan, Server, ServerGroup, User};
use App\Services\Plugin\PluginManager;
use App\Utils\Helper;

admin_setting(['secure_path' => 'testadmin', 'app_url' => $url, 'app_name' => 'Xboard']);
[$basic, $vip] = [ServerGroup::forceCreate(['name' => '普通']), ServerGroup::forceCreate(['name' => 'VIP'])];
$plans = [];
foreach ([$basic, $vip] as $g) {
    $plans[$g->id] = Plan::forceCreate(['name' => $g->name . '套餐', 'group_id' => $g->id, 'transfer_enable' => 100, 'show' => true, 'sell' => true, 'renew' => true, 'prices' => ['monthly' => 10]]);
}
foreach ([['admin@example.com', $vip, true], ['one@example.com', $basic, false], ['two@example.com', $vip, false]] as [$email, $g, $admin]) {
    User::forceCreate(['email' => $email, 'password' => password_hash('test-password', PASSWORD_DEFAULT), 'uuid' => Helper::guid(true), 'token' => Helper::guid(), 'is_admin' => $admin,
        'group_id' => $g->id, 'plan_id' => $plans[$g->id]->id, 'transfer_enable' => 100 << 30, 'u' => 0, 'd' => 0, 'expired_at' => time() + 30 * 86400]);
}
$node = fn($name, $port, $groups, $host = '127.0.0.1') => Server::forceCreate(['type' => 'shadowsocks', 'name' => $name, 'group_ids' => array_map(fn($g) => (string) $g->id, $groups), 'host' => $host, 'port' => (string) $port, 'server_port' => $port, 'rate' => 1, 'show' => true, 'enabled' => true, 'protocol_settings' => ['cipher' => 'aes-128-gcm']]);
$node('Node A', 11001, [$basic]);
$node('Node B', 11002, [$vip]);
$node('Public', getenv('PUBLIC_PORT') ?: 8388, [$basic, $vip], getenv('PUBLIC_HOST') ?: '192.0.2.10');
$m = app(PluginManager::class);
$m->install('mpx_fleet');
$m->enable('mpx_fleet');
if ($key = getenv('MPX_CLIENT_PUBLIC_KEY')) { // the clients of a test have a key of their own
    App\Models\Plugin::where('code', 'mpx_fleet')->first()->update(['config' => json_encode(['client_key' => $key])]);
}
echo "panel ready\n";
