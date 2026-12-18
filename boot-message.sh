#!/bin/sh
# RustShell-OS boot easter egg.
# Invoked by rustshell-init (PID 1); no external commands are required.
printf '%s\n' 'Создатель пидор' >> /var/log/rustshell-boot.log
