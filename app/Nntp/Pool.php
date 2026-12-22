<?php

namespace App\Nntp;

use Illuminate\Support\Facades\Log;

/**
 * Up to NNTP_CONNECTIONS connections for one pass, each request in its own Fiber so they run side by side.
 * If the provider refuses connections (its limit), the pool carries on with the ones it has. If compressed
 * headers fail, compression is switched off and the request is retried.
 */
class Pool
{
    public readonly int $size;

    public bool $compressed = false;

    public bool $compress;

    private int $limit;

    private int $open = 0;

    /** @var Connection[] */
    private array $idle = [];

    /** @var Task[] not yet started */
    private array $queue = [];

    /** @var Task[] started, keyed by object id */
    private array $active = [];

    private array $cfg;

    /** @var \Closure(bool): Connection */
    private \Closure $factory;

    public function __construct(?int $size = null, ?\Closure $factory = null)
    {
        $this->cfg = config('nzbforge.nntp');
        $this->size = $this->limit = $size ?: $this->cfg['connections'];
        $this->compress = $this->cfg['compress'];
        $this->factory = $factory ?? fn (bool $compress) => app()->make(Connection::class, ['compress' => $compress]);
    }

    public function submit(\Closure $fn, ?string $group = null): Task
    {
        $task = new Task($this, fn () => $this->call($fn, $group));
        $this->queue[] = $task;
        $this->startQueued();

        return $task;
    }

    public function connections(): int
    {
        return $this->open;
    }

    /** Open the first connection now, so bad credentials fail the pass instead of every group. */
    public function connect(): void
    {
        $this->submit(fn () => null)->result();
    }

    public function group(string $name): array
    {
        return $this->submit(function (Connection $c) use ($name) {
            $c->currentGroup = null;
            $out = $c->group($name);
            $c->currentGroup = $name;

            return $out;
        })->result();
    }

    private function startQueued(): void
    {
        while ($this->queue && count($this->active) < $this->size) {
            $task = array_shift($this->queue);
            $task->fiber = new \Fiber(function () use ($task) {
                try {
                    $task->value = ($task->run)();
                } catch (\Throwable $e) {
                    $task->error = $e;
                }
                $task->done = true;
            });
            $this->active[spl_object_id($task)] = $task;
            $this->resume($task);
        }
    }

    private function resume(Task $task, ?bool $readable = null): void
    {
        $task->waiting = $task->fiber->isStarted() ? $task->fiber->resume($readable) : $task->fiber->start();
        if ($task->fiber->isTerminated()) {
            unset($this->active[spl_object_id($task)]);
        }
    }

    /** Drive all running requests until $target is done. */
    public function wait(Task $target): void
    {
        while (! $target->done) {
            $this->startQueued();
            if ($target->done) {
                break;
            }
            if (! $this->active) {
                throw new \LogicException('request is not queued');
            }
            $read = [];
            $until = INF;
            foreach ($this->active as $id => $t) {
                [$sock, $deadline] = $t->waiting;
                if ($sock !== null) {
                    $read[$id] = $sock;
                }
                $until = min($until, $deadline);
            }
            $left = max(0.0, $until - microtime(true));
            if ($read) {
                $w = $e = null;
                if (@stream_select($read, $w, $e, (int) $left, (int) (fmod($left, 1) * 1e6)) === false) {
                    $read = [];
                }
            } elseif ($left > 0) {
                usleep((int) ($left * 1e6));
            }
            $now = microtime(true);
            foreach ($this->active as $id => $t) {
                if (isset($read[$id]) || $t->waiting[1] <= $now) {
                    $this->resume($t, isset($read[$id]));
                }
            }
        }
        $this->startQueued();
    }

    public function cancel(Task $task): void
    {
        $this->queue = array_values(array_filter($this->queue, fn ($t) => $t !== $task));
    }

    private function acquire(bool $fresh): Connection
    {
        while (true) {
            while ($this->idle) {
                $c = array_pop($this->idle);
                if ($this->usable($c, $fresh)) {
                    return $c;
                }
            }
            if ($this->open < $this->limit) {
                $this->open++;
                try {
                    $c = ($this->factory)($this->compress);
                } catch (\Throwable $e) {
                    $this->open--;
                    if ($this->open === 0) {
                        throw $e;
                    }
                    $this->limit = $this->open;
                    Log::warning("could not open another connection ({$e->getMessage()}); continuing with {$this->open}");

                    continue;
                }
                $c->lastUsed = microtime(true);
                $this->compressed = $this->compressed || $c->compressed;

                return $c;
            }
            \Fiber::suspend([null, microtime(true) + 0.05]); // all connections busy
        }
    }

    /** Providers close idle connections; reusing one caused runs of failed groups. */
    private function usable(Connection $c, bool $fresh): bool
    {
        if ($fresh) {
            $this->discard($c);

            return false;
        }
        if (microtime(true) - $c->lastUsed < $this->cfg['idle_check']) {
            return true;
        }
        try {
            $c->ping();

            return true;
        } catch (\Throwable $e) {
            Log::info("idle connection was closed by the server ({$e->getMessage()}); reconnecting");
            $this->discard($c);

            return false;
        }
    }

    private function release(Connection $c): void
    {
        $c->lastUsed = microtime(true);
        $this->idle[] = $c;
    }

    private function discard(Connection $c): void
    {
        $this->open--;
        $c->close();
    }

    private function call(\Closure $fn, ?string $group): mixed
    {
        $retries = $this->cfg['retries'];
        for ($attempt = 1; ; $attempt++) {
            $c = null;
            try {
                $c = $this->acquire($attempt > 2); // after two failures don't trust any pooled connection
                if ($group !== null && $c->currentGroup !== $group) {
                    $c->currentGroup = null;
                    $c->group($group);
                    $c->currentGroup = $group;
                }
                $out = $fn($c);
            } catch (ResponseTooLarge $e) {
                if ($c) {
                    $this->discard($c); // mid-reply: no reuse, and no retry of a hostile reply
                }
                throw $e;
            } catch (NntpException $e) {
                if ($c) {
                    $this->release($c); // NNTP error reply (e.g. 411 no such group): connection is fine
                }
                throw $e;
            } catch (ConnectionException|DecodeException $e) {
                if ($c) {
                    $this->discard($c);
                }
                // Only a reply that can't be decoded says compression is the problem
                $badStream = $e instanceof DecodeException || str_starts_with($e->getMessage(), 'unexpected reply');
                if ($badStream && $c?->compressed && $this->compress) {
                    $this->compress = false;
                    Log::warning("compressed headers failed ({$e->getMessage()}); switching compression off");
                }
                if ($attempt >= $retries || ($e instanceof TimeoutException && $attempt >= 2)) {
                    throw $e; // a range that times out twice is fetched in smaller pieces instead
                }
                Log::info("retrying after: {$e->getMessage()} (attempt ".($attempt + 1)."/$retries)");
                usleep((int) (min(0.5 * $attempt, 3) * 1e6));

                continue;
            }
            $this->release($c);

            return $out;
        }
    }

    public function close(): void
    {
        $this->queue = $this->active = [];
        foreach ($this->idle as $c) {
            $c->close();
        }
        $this->idle = [];
        $this->open = 0;
    }
}
