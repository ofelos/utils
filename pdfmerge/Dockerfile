# Die glibc der Build-Umgebung ist die älteste, mit der das Programm läuft. Deshalb
# Debian bookworm und nicht das neuere System des CI-Runners.
FROM debian:bookworm-slim AS build

ARG BLOOD_VERSION=0.0.25
ARG BLOOD_SHA256=0c5e90877eda2a174500dbe02f37b35b0c5e771a7e60919b3eb42cb517fd7e84

# Blood braucht Clang 16 oder neuer, das Paket ohne Versionsnummer ist in bookworm 14.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates clang-19 curl git libc6-dev lld-19 \
    && rm -rf /var/lib/apt/lists/*

RUN curl -fsSL --retry 5 --retry-all-errors -o /tmp/blood.tar.gz \
    https://github.com/anomalyco/blood/releases/download/v${BLOOD_VERSION}/blood-${BLOOD_VERSION}-linux-x86_64.tar.gz \
    && echo "${BLOOD_SHA256}  /tmp/blood.tar.gz" | sha256sum -c - \
    && mkdir /opt/blood \
    && tar -xzf /tmp/blood.tar.gz -C /opt/blood \
    && rm /tmp/blood.tar.gz

WORKDIR /build

COPY *.blood package.lock ./
RUN /opt/blood/blood pkg fetch \
    && /opt/blood/blood lint \
    && /opt/blood/blood test \
    && /opt/blood/blood build -o /out/pdfmerge \
    && cat /opt/blood/LICENSE /opt/blood/THIRD-PARTY-NOTICES.md > /out/pdfmerge-licenses.txt

# Nur das Ergebnis, zum Herausschreiben mit: docker build --output dist pdfmerge
FROM scratch
COPY --from=build /out/ /
