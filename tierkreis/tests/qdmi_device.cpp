#include "cxx_qdmi/device.h"

#include <cstring>
#include <memory>
#include <string>
#include <string_view>
#include <unordered_map>

struct CXX_QDMI_Device_Session_impl_d {};

struct JobState {
    std::string id;
    size_t shots = 0;
    size_t polls = 0;
    bool fail = false;
    bool hold = false;
    bool cancelled = false;
};

struct CXX_QDMI_Device_Job_impl_d {
    std::shared_ptr<JobState> state = std::make_shared<JobState>();
};

namespace {
std::unordered_map<std::string, std::shared_ptr<JobState>> submitted;
size_t next_id = 0;

int write_value(const void *source, size_t length, size_t size, void *out, size_t *written) {
    if (written) {
        *written = length;
    }
    if (out) {
        if (size < length) {
            return QDMI_ERROR_INVALIDARGUMENT;
        }
        std::memcpy(out, source, length);
    }
    return QDMI_SUCCESS;
}
}

int CXX_QDMI_device_initialize() { return QDMI_SUCCESS; }
int CXX_QDMI_device_finalize() {
    submitted.clear();
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_session_alloc(CXX_QDMI_Device_Session *session) {
    *session = new CXX_QDMI_Device_Session_impl_d;
    return QDMI_SUCCESS;
}
int CXX_QDMI_device_session_init(CXX_QDMI_Device_Session) { return QDMI_SUCCESS; }
void CXX_QDMI_device_session_free(CXX_QDMI_Device_Session session) { delete session; }

int CXX_QDMI_device_session_set_parameter(CXX_QDMI_Device_Session,
                                          QDMI_Device_Session_Parameter, size_t, const void *) {
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_session_create_device_job(CXX_QDMI_Device_Session, CXX_QDMI_Device_Job *job) {
    *job = new CXX_QDMI_Device_Job_impl_d;
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_session_retrieve_device_job_by_id(CXX_QDMI_Device_Session, const char *id,
                                                     CXX_QDMI_Device_Job *job) {
    const auto found = submitted.find(id);
    if (found == submitted.end()) {
        return QDMI_ERROR_NOTFOUND;
    }
    *job = new CXX_QDMI_Device_Job_impl_d{found->second};
    return QDMI_SUCCESS;
}

void CXX_QDMI_device_job_free(CXX_QDMI_Device_Job job) { delete job; }

int CXX_QDMI_device_job_set_parameter(CXX_QDMI_Device_Job job, QDMI_Device_Job_Parameter param,
                                      size_t size, const void *value) {
    if (param != QDMI_DEVICE_JOB_PARAMETER_SHOTSNUM || size != sizeof(size_t)) {
        return QDMI_ERROR_INVALIDARGUMENT;
    }
    std::memcpy(&job->state->shots, value, size);
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_job_set_programs(CXX_QDMI_Device_Job job, QDMI_Program_Format format,
                                     size_t count, const size_t *sizes, const void *const *programs) {
    if (count != 1) {
        return QDMI_ERROR_INVALIDARGUMENT;
    }
    const std::string_view program(static_cast<const char *>(programs[0]), sizes[0]);
    if (format == QDMI_PROGRAM_FORMAT_QPY) {
        // Embedded NULs must survive binary payload decoding.
        return program == std::string_view("Q\0Y", 3) ? QDMI_SUCCESS : QDMI_ERROR_INVALIDARGUMENT;
    }
    if (format != QDMI_PROGRAM_FORMAT_QASM2 || !program.ends_with('\0')) {
        return QDMI_ERROR_INVALIDARGUMENT;
    }
    job->state->fail = program.starts_with("fail");
    job->state->hold = program.starts_with("hold");
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_job_query_property(CXX_QDMI_Device_Job job, QDMI_Device_Job_Property prop,
                                       size_t size, void *value, size_t *written) {
    if (prop != QDMI_DEVICE_JOB_PROPERTY_ID) {
        return QDMI_ERROR_NOTSUPPORTED;
    }
    const auto &id = job->state->id;
    return write_value(id.c_str(), id.size() + 1, size, value, written);
}

int CXX_QDMI_device_job_submit(CXX_QDMI_Device_Job job) {
    job->state->id = std::to_string(++next_id);
    submitted.emplace(job->state->id, job->state);
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_job_cancel(CXX_QDMI_Device_Job job) {
    job->state->cancelled = true;
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_job_check(CXX_QDMI_Device_Job job, QDMI_Job_Status *status) {
    auto &state = *job->state;
    if (state.cancelled) {
        *status = QDMI_JOB_STATUS_CANCELED;
    } else if (state.fail) {
        *status = QDMI_JOB_STATUS_FAILED;
    } else if (state.polls++ == 0) {
        *status = QDMI_JOB_STATUS_QUEUED;
    } else if (state.hold || state.polls <= 3) {
        *status = QDMI_JOB_STATUS_RUNNING;
    } else {
        *status = QDMI_JOB_STATUS_DONE;
    }
    return QDMI_SUCCESS;
}

int CXX_QDMI_device_job_get_results(CXX_QDMI_Device_Job job, size_t index, QDMI_Job_Result result,
                                    size_t size, void *value, size_t *written) {
    if (index != 0) {
        return QDMI_ERROR_OUTOFRANGE;
    }
    switch (result) {
    case QDMI_JOB_RESULT_HIST_KEYS:
        return write_value("00", sizeof("00"), size, value, written);
    case QDMI_JOB_RESULT_HIST_VALUES:
        return write_value(&job->state->shots, sizeof(size_t), size, value, written);
    default:
        return QDMI_ERROR_NOTSUPPORTED;
    }
}

int CXX_QDMI_device_job_get_program(CXX_QDMI_Device_Job, size_t, size_t, void *, size_t *) {
    return QDMI_ERROR_NOTSUPPORTED;
}
int CXX_QDMI_device_job_get_program_status(CXX_QDMI_Device_Job, size_t, QDMI_Job_Status *) {
    return QDMI_ERROR_NOTSUPPORTED;
}
int CXX_QDMI_device_job_wait(CXX_QDMI_Device_Job, size_t) { return QDMI_ERROR_NOTSUPPORTED; }
int CXX_QDMI_device_session_query_device_property(CXX_QDMI_Device_Session, QDMI_Device_Property,
                                                size_t, void *, size_t *) {
    return QDMI_ERROR_NOTSUPPORTED;
}
int CXX_QDMI_device_session_query_site_property(CXX_QDMI_Device_Session, CXX_QDMI_Site,
                                              QDMI_Site_Property, size_t, void *, size_t *) {
    return QDMI_ERROR_NOTSUPPORTED;
}
int CXX_QDMI_device_session_query_operation_property(CXX_QDMI_Device_Session, CXX_QDMI_Operation,
                                                    size_t, const CXX_QDMI_Site *, size_t,
                                                    const double *, QDMI_Operation_Property,
                                                    size_t, void *, size_t *) {
    return QDMI_ERROR_NOTSUPPORTED;
}
