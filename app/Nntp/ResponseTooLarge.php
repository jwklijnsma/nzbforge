<?php

namespace App\Nntp;

/** A reply went over NNTP_MAX_RESPONSE_MB: not retried. */
class ResponseTooLarge extends DecodeException {}
