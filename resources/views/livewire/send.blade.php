@php($state = $sent[$guid] ?? null)
<button @class(['send', 'small' => $small, 'bad' => $state && $state !== 'sent']) wire:click="send('{{ $guid }}')" wire:loading.attr="disabled" wire:target="send('{{ $guid }}')"
    title="{{ $state && $state !== 'sent' ? $state : "Send to $downloader" }}" @disabled($state === 'sent')>{{ $state === 'sent' ? '✓ Sent' : ($small ? 'Send' : "Send to $downloader") }}</button>
