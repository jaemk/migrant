# Minimal image with a `migrant` CLI release binary.
#
# The Linux musl release builds are fully static (their openssl is vendored), so
# they run on a bare alpine base with only CA certificates added for TLS.
#
# The release workflow builds this from the binaries it attaches to the GitHub
# release, after `stage.sh` puts them in `amd64/` and `arm64/`. To build by hand:
#   gh release download cli-v1.0.0-rc.11 --repo jaemk/migrant --pattern '*musl*' --dir dist
#   bash docker/stage.sh dist
#   docker build -t migrant docker
#
# Nothing runs in the final stage, so another platform builds without emulation.
FROM --platform=$BUILDPLATFORM alpine:3.23 AS certs
RUN apk add --no-cache ca-certificates

FROM alpine:3.23
ARG TARGETARCH
COPY --from=certs /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --chmod=755 ${TARGETARCH}/migrant /usr/local/bin/migrant

# Mount a project here: docker run --rm -v "$PWD:/project" jaemk/migrant status
WORKDIR /project
USER 10001:10001

ENTRYPOINT ["migrant"]
CMD ["--help"]
