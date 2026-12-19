FROM golang:1.26.9-alpine AS build
WORKDIR /src
COPY go.mod *.go ./
RUN go test ./... && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /zip-transfer .

FROM scratch
COPY --from=build /zip-transfer /zip-transfer
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["/zip-transfer"]
