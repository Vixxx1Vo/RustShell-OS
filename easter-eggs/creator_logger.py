#!/usr/bin/env python3
"""Isolated developer joke. This file is not part of the OS or build pipeline."""

import logging
import time

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s %(levelname)s %(message)s",
)

while True:
    logging.info("Создатель Гей пидорас и любит мальчиков")
    time.sleep(60)
