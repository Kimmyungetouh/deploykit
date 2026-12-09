# Serves the index.html of the build context; create this page before building.
FROM busybox:1.36.1
WORKDIR /www
COPY index.html .
EXPOSE 8080
HEALTHCHECK --interval=2s --timeout=2s --retries=3 CMD wget -q -O /dev/null http://127.0.0.1:8080/ || exit 1
CMD ["httpd", "-f", "-p", "8080", "-h", "/www"]
