Mandelbrot can now use UnifiedPush for wake-ups without polling. Push is off by
default; choose a distributor and enter an HTTPS gateway in Account Settings →
Notifications to turn it on. Registration uses Matrix's `event_id_only` format.
It is tested with KUnifiedPush's distributor.
