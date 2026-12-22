# Built by .github/workflows/release.yml from the packaged Linux programs in
# amd64/ and arm64/.
FROM gcr.io/distroless/static-debian12:nonroot
ARG TARGETARCH
COPY ${TARGETARCH}/emmy-noether /usr/local/bin/emmy-noether
COPY ${TARGETARCH}/LICENSE ${TARGETARCH}/THIRD-PARTY-LICENSES.txt ${TARGETARCH}/echarts-LICENSE.txt /licenses/
# the database: /data/emmy-noether/noether.db, writable for the unprivileged user
COPY --chown=nonroot:nonroot packaging/data/ /data/
ENV XDG_DATA_HOME=/data
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/emmy-noether"]
CMD ["serve", "--addr", "0.0.0.0:8080", "--no-browser"]
