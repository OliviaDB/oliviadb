# SPDX-License-Identifier: Apache-2.0
FROM python:3.14-slim AS app
WORKDIR /app
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt
COPY main.py .
COPY shop_app shop_app
USER 10001
CMD ["uvicorn", "main:app", "--host", "0.0.0.0", "--port", "8000"]

FROM app AS test
USER root
COPY requirements-test.txt .
RUN pip install --no-cache-dir -r requirements-test.txt
COPY tests tests
USER 10001
CMD ["python", "-m", "pytest", "-q", "-p", "no:cacheprovider", "tests"]
