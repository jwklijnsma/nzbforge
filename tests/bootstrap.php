<?php

// A throwaway database and state directory, set before Laravel reads the environment
$dir = sys_get_temp_dir().'/nzbforge-test-'.getmypid();
@mkdir($dir, 0700, true);
foreach (['DATABASE_URL' => "sqlite:///$dir/test.db", 'NZBFORGE_STATE_DIR' => "$dir/state",
    'APP_KEY' => 'base64:'.base64_encode(random_bytes(32))] as $k => $v) {
    putenv("$k=$v");
    $_ENV[$k] = $_SERVER[$k] = $v;
}

require __DIR__.'/../vendor/autoload.php';
