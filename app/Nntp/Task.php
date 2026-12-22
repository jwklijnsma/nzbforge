<?php

namespace App\Nntp;

/** One request queued on the pool; result() runs the pool until it is finished. */
final class Task
{
    public ?\Fiber $fiber = null;

    public bool $done = false;

    public mixed $value = null;

    public ?\Throwable $error = null;

    /** [socket, deadline] the fiber waits on */
    public ?array $waiting = null;

    public function __construct(private readonly Pool $pool, public readonly \Closure $run) {}

    public function result(): mixed
    {
        $this->pool->wait($this);
        if ($this->error) {
            throw $this->error;
        }

        return $this->value;
    }

    public function cancel(): void
    {
        $this->pool->cancel($this);
    }
}
