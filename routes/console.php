<?php

use Illuminate\Support\Facades\Schedule;

// Daily retention/junk cleanup and database tidying (empty MAINTENANCE_AT turns it off), in the TZ time zone
if (($at = config('nzbforge.cleanup.maintenance_at')) !== '' && preg_match('/^([01]?\d|2[0-3]):[0-5]\d$/', $at)) {
    Schedule::command('nzbforge:cleanup')->dailyAt(str_pad($at, 5, '0', STR_PAD_LEFT))->timezone(config('nzbforge.display_timezone'));
}
