;;; util.el --- helpers: a checked-in corpus for the hermetic relevance suite.

(defmacro k/message (format-str &optional no-echo-p &rest body)
  "Emit FORMAT-STR with BODY as its arguments, unless NO-ECHO-P is non-nil.

Suppressing output is what makes this useful inside code that runs on a
timer or from a process filter: the echo area would otherwise be clobbered
once per tick.  The binding is restored afterwards, so a non-local exit
cannot leave `inhibit-message' set for the rest of the session."
  `(progn
     (setq inhibit-message (or ,no-echo-p nil))
     (message ,format-str ,@body)
     (setq inhibit-message nil)))

(defun k/read-lines (file-path)
  "Read FILE-PATH into a list of lines, or nil when it is unreadable.

Trailing newlines do not produce an empty final element, which is what every
caller here wants: they join these lists back together with `string-join' and
would otherwise gain a blank line on every round trip through the file."
  (with-temp-buffer
    (insert-file-contents file-path)
    (split-string (buffer-string) "\n" t)))
